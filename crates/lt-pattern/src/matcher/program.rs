//! Boolean token regexes only need the forward Thompson machine. Keep its
//! transitions in flat arrays, with one reusable traversal buffer per worker.
//! Regexes that cannot be represented here use the ordinary engine.
use regex_automata::{
    nfa::thompson::{State, WhichCaptures, NFA},
    util::{
        look::{Look, LookMatcher},
        primitives::StateID,
    },
};
use std::cell::RefCell;

#[derive(Clone, Copy, Debug)]
enum Op {
    Byte(u8, u8, u16),
    Ranges(u16, u16),
    Look(Look, u16),
    Split(u16, u16),
    Branches(u16, u16),
    Fail,
    Match,
}

#[derive(Debug, Clone)]
pub struct Program {
    start: u16,
    code: Box<[Op]>,
    ranges: Box<[(u8, u8, u16)]>,
    branches: Box<[u16]>,
}

#[derive(Default)]
struct Scratch {
    current: Vec<u16>,
    next: Vec<u16>,
    seen: Vec<u32>,
    generation: u32,
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::default();
}

impl Program {
    pub(super) fn compile(source: &str) -> Option<Self> {
        let nfa = NFA::compiler()
            .configure(
                NFA::config()
                    .which_captures(WhichCaptures::None)
                    .nfa_size_limit(Some(10 * (1 << 20))),
            )
            .build(source)
            .ok()?;
        u16::try_from(nfa.states().len()).ok()?;
        let id = |s: StateID| s.as_usize() as u16;
        let mut code = Vec::with_capacity(nfa.states().len());
        let mut ranges = Vec::new();
        let mut branches = Vec::new();
        for state in nfa.states() {
            code.push(match state {
                State::ByteRange { trans } => Op::Byte(trans.start, trans.end, id(trans.next)),
                State::Sparse(s) => {
                    let start = ranges.len() as u16;
                    ranges.extend(s.transitions.iter().map(|t| (t.start, t.end, id(t.next))));
                    Op::Ranges(start, u16::try_from(ranges.len()).ok()?)
                }
                State::Look { look, next } => Op::Look(*look, id(*next)),
                State::BinaryUnion { alt1, alt2 } => Op::Split(id(*alt1), id(*alt2)),
                State::Union { alternates } => {
                    let start = branches.len() as u16;
                    branches.extend(alternates.iter().copied().map(id));
                    Op::Branches(start, u16::try_from(branches.len()).ok()?)
                }
                State::Match { .. } => Op::Match,
                State::Fail => Op::Fail,
                State::Capture { .. } | State::Dense(_) => return None,
            });
        }
        Some(Self {
            start: id(nfa.start_unanchored()),
            code: code.into_boxed_slice(),
            ranges: ranges.into_boxed_slice(),
            branches: branches.into_boxed_slice(),
        })
    }

    pub(super) fn is_match(&self, text: &str) -> bool {
        SCRATCH.with_borrow_mut(|s| self.search(text.as_bytes(), s))
    }

    fn search(&self, bytes: &[u8], s: &mut Scratch) -> bool {
        let look = LookMatcher::new();
        if s.seen.len() < self.code.len() {
            s.seen.resize(self.code.len(), 0);
        }
        s.current.clear();
        s.next.clear();
        s.current.push(self.start);
        // Each state can be visited at most once per input position, even
        // for nullable loops. Search order is immaterial without captures.
        for at in 0..=bytes.len() {
            s.generation = s.generation.wrapping_add(1);
            if s.generation == 0 {
                s.seen.fill(0);
                s.generation = 1;
            }
            while let Some(pc) = s.current.pop() {
                if s.seen[pc as usize] == s.generation {
                    continue;
                }
                s.seen[pc as usize] = s.generation;
                match self.code[pc as usize] {
                    Op::Match => return true,
                    Op::Fail => {}
                    Op::Byte(lo, hi, to) => {
                        if at < bytes.len() && (lo..=hi).contains(&bytes[at]) {
                            s.next.push(to);
                        }
                    }
                    Op::Ranges(start, end) => {
                        if let Some(&b) = bytes.get(at) {
                            for &(lo, hi, to) in &self.ranges[start as usize..end as usize] {
                                if b < lo {
                                    break;
                                }
                                if b <= hi {
                                    s.next.push(to);
                                    break;
                                }
                            }
                        }
                    }
                    Op::Split(a, b) => s.current.extend([a, b]),
                    Op::Branches(start, end) => s
                        .current
                        .extend_from_slice(&self.branches[start as usize..end as usize]),
                    Op::Look(test, to) => {
                        if look.matches(test, bytes, at) {
                            s.current.push(to);
                        }
                    }
                }
            }
            if s.next.is_empty() {
                return false;
            }
            std::mem::swap(&mut s.current, &mut s.next);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boolean_program_matches_reference() {
        for pat in [
            r"NN.*",
            r"(a?|b*)*c",
            r"(?i)\p{L}[\p{L}\d]*",
            r"\b[a-z]+\b",
            r"(?m:^x$)",
            r"\s+|\d+|é|中|🙂",
            r"(?:|a|b|c)",
            r"[А-ЯЁ].{0,3}",
        ] {
            let source = format!("^(?:{pat})$");
            let reference = super::super::token_regex(&source).unwrap();
            let compact = Program::compile(&source).unwrap();
            for s in [
                "", "NN", "NNS", "abc", "ab", "x", " x ", "aaaabc", "中", "🙂", "Ёлка", "Մատ",
                "aБ", "é", "\n", "123",
            ] {
                assert_eq!(
                    compact.is_match(s),
                    reference.is_match(s),
                    "{pat:?} on {s:?}"
                );
            }
        }
    }
}
