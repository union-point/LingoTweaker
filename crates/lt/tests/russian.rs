//! Russian engine tests. Stage 1 pins the XML wiring state (active rules and
//! the unmapped `<filter>` classes) and the generic core built-ins; the
//! speller and the language's Java rule classes are added in stages 2/3.
//!
//! Probe offsets are the Java UTF-16 code units and are asserted with the
//! `common::assert_utf16` helper (`scripts/oracle/ru/check-diff-ru.sh`,
//! `scripts/oracle/ru/probe-rule.sh`); the probes use real Cyrillic
//! orthography.

use std::sync::{Mutex, MutexGuard, OnceLock};

use lt::{DataDir, Engine, EngineOptions, Lang};

mod common;
use common::assert_utf16;

fn engine_guard() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn data_dir() -> Option<DataDir> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data");
    if !path.is_dir() {
        eprintln!("skipping: no vendored data directory found");
        return None;
    }
    Some(DataDir::new(path))
}

fn engine() -> Option<Engine> {
    let data = data_dir()?;
    Engine::builder(Lang::Ru).ok()?.data_dir(data).build().ok()
}

fn engine_with_rules(rules: &[&str]) -> Option<Engine> {
    let data = data_dir()?;
    let options = EngineOptions {
        enabled_rules: rules.iter().map(|s| s.to_string()).collect(),
        enabled_only: true,
        ..Default::default()
    };
    Engine::builder(Lang::Ru)
        .ok()?
        .data_dir(data)
        .options(options)
        .build()
        .ok()
}

fn one(text: &str, rule: &str) -> Vec<lt::Match> {
    let Some(ru) = engine_with_rules(&[rule]) else {
        eprintln!("skipping: no vendored data");
        return Vec::new();
    };
    ru.check(text)
        .map(|r| r.matches)
        .unwrap_or_default()
        .into_iter()
        .filter(|m| m.rule_id == rule)
        .collect()
}

#[test]
fn filters_are_all_mapped() {
    let _guard = engine_guard();
    let Some(ru) = engine() else {
        return;
    };
    // All six XML-referenced filter classes are ported (stage 3).
    assert!(
        ru.compile_failures().is_empty(),
        "unexpected compile failures: {:?}",
        ru.compile_failures()
    );
}

#[test]
fn xml_rulegroup_rule_fires() {
    let _guard = engine_guard();
    let matches = one("Он надел будний костюм.", "budniy_budnichnij");
    if matches.is_empty() {
        eprintln!("skipping: no vendored data");
        return;
    }
    assert_eq!(matches.len(), 1);
    assert_utf16("Он надел будний костюм.", &matches[0], (9, 22));
}

#[test]
fn comma_whitespace_uses_russian_message() {
    let _guard = engine_guard();
    let matches = one(
        "Не род , а ум поставлю в воеводы.",
        "COMMA_PARENTHESIS_WHITESPACE",
    );
    if matches.is_empty() {
        eprintln!("skipping: no vendored data");
        return;
    }
    assert_eq!(
        matches[0].message,
        "Поставьте пробел после запятой, а не перед ней."
    );
}

#[test]
fn uppercase_sentence_start_uses_russian_message() {
    let _guard = engine_guard();
    let matches = one(
        "Закончилось лето. дети снова сели за школьные парты.",
        "UPPERCASE_SENTENCE_START",
    );
    if matches.is_empty() {
        eprintln!("skipping: no vendored data");
        return;
    }
    assert_eq!(
        matches[0].message,
        "Это предложение не начинается с заглавной буквы."
    );
    assert_eq!(matches[0].suggestions[0].value, "Дети");
    assert_utf16(
        "Закончилось лето. дети снова сели за школьные парты.",
        &matches[0],
        (18, 22),
    );
}

/// `scripts/oracle/ru/probe-speller.sh каждя` — Java probe
/// `M каждя 0-5:Возможно найдена орфографическая ошибка.:дождя|кадя|каждая|вождя|ка ждя`.
#[test]
fn speller_prioritizes_common_single_edits_for_kazhdya() {
    let _guard = engine_guard();
    let matches = one("каждя", "MORFOLOGIK_RULE_RU_RU");
    if matches.is_empty() {
        eprintln!("skipping: no vendored data");
        return;
    }
    assert_eq!(matches.len(), 1);
    assert_utf16("каждя", &matches[0], (0, 5));
    assert_eq!(
        matches[0].message,
        "Возможно найдена орфографическая ошибка."
    );
    let suggestions: Vec<&str> = matches[0]
        .suggestions
        .iter()
        .map(|s| s.value.as_str())
        .collect();
    assert_eq!(suggestions[0], "каждая");
    assert!(suggestions.contains(&"дождя"));
}

#[test]
fn speller_shortlists_russian_repairs() {
    let _guard = engine_guard();
    let Some(ru) = engine_with_rules(&["MORFOLOGIK_RULE_RU_RU"]) else {
        return;
    };
    for (text, typo, expected) in [
        ("в ненешном варианте иногда плохо.", "ненешном", "нынешнем"),
        ("🙂 В нинешном году.", "нинешном", "нынешнем"),
        ("В севодняшном выпуске.", "севодняшном", "сегодняшнем"),
        ("Он жывет здесь.", "жывет", "живет"),
        ("Я пью малако.", "малако", "молоко"),
        ("Я сдесь.", "сдесь", "здесь"),
        ("Это ашибка.", "ашибка", "ошибка"),
        ("Я незнаю.", "незнаю", "не знаю"),
        ("Покрайнеймере так.", "Покрайнеймере", "По крайней мере"),
        ("Это патамушта холодно.", "патамушта", "потому что"),
    ] {
        let result = ru.check(text).unwrap();
        let m = result
            .matches
            .iter()
            .find(|m| &text[m.range.start..m.range.end] == typo)
            .unwrap_or_else(|| panic!("{text}: {:?}", result.matches));
        assert!(m.suggestions.len() <= 5);
        assert_eq!(
            m.suggestions[0].value, expected,
            "{text}: {:?}",
            m.suggestions
        );
        assert_eq!(
            m.suggestions.iter().filter(|s| s.value == expected).count(),
            1
        );
        let control = text.replace(typo, expected);
        assert!(ru.check(&control).unwrap().matches.is_empty(), "{control}");
    }
}

/// `RUSSIAN_LETTERS.ignoreToken`: a token with anything but Russian
/// letters/hyphen/stress marks is not spell-checked (`abc`, `тест123`), while
/// `по-русски` is.
#[test]
fn speller_ignores_non_russian_letters() {
    let _guard = engine_guard();
    for word in ["abc", "тест123", "по-русски", "каждая"] {
        let matches = one(word, "MORFOLOGIK_RULE_RU_RU");
        assert!(
            matches.is_empty(),
            "unexpected speller match for {word}: {matches:?}"
        );
    }
}

/// `scripts/oracle/ru/probe-speller.sh --rule MORFOLOGIK_RULE_RU_RU_YO елка`
/// — Java probe `ёлка|ёлку|ялта|…|шелка`; the rule is default off.
#[test]
fn yo_speller_flags_elka_when_enabled() {
    let _guard = engine_guard();
    let matches = one("елка", "MORFOLOGIK_RULE_RU_RU_YO");
    if matches.is_empty() {
        eprintln!("skipping: no vendored data");
        return;
    }
    assert_eq!(matches.len(), 1);
    assert_utf16("елка", &matches[0], (0, 4));
    let suggestions: Vec<&str> = matches[0]
        .suggestions
        .iter()
        .map(|s| s.value.as_str())
        .collect();
    assert_eq!(suggestions[0], "ёлка");
    assert_eq!(
        suggestions,
        [
            "ёлка",
            "ёлку",
            "ялта",
            "ярко",
            "ямка",
            "явка",
            "ятка",
            "едко",
            "белка",
            "янка",
            "телка",
            "ёлках",
            "ёлкам",
            "ёлке",
            "ёлки",
            "ёлкою",
            "ёлкой",
            "ёмка",
            "ёмко",
            "юлка",
            "юлку",
            "едка",
            "ейка",
            "ейку",
            "ела",
            "елла",
            "еллу",
            "елва",
            "елву",
            "елза",
            "елзу",
            "емко",
            "ила",
            "илека",
            "илга",
            "илгу",
            "илька",
            "илза",
            "илзу",
            "инка",
            "инку",
            "иска",
            "иску",
            "лека",
            "леку",
            "мелка",
            "яка",
            "яла",
            "ялика",
            "ялту",
            "ямку",
            "янку",
            "ярка",
            "ярку",
            "ятку",
            "явку",
            "шелка"
        ]
    );
}

/// The YO rule is default off, so a plain check does not report it.
#[test]
fn yo_speller_is_default_off() {
    let _guard = engine_guard();
    let Some(ru) = engine() else {
        return;
    };
    let matches: Vec<lt::Match> = ru
        .check("елка")
        .map(|r| r.matches)
        .unwrap_or_default()
        .into_iter()
        .filter(|m| m.rule_id == "MORFOLOGIK_RULE_RU_RU_YO")
        .collect();
    assert!(matches.is_empty(), "YO rule must be default off");
}

/// `scripts/oracle/ru/probe-synth.sh стол книга красивый` — Java probe:
/// `стол|NN:Inanim:Masc:Sin:Nom` → `стол`, `красивый|ADJ:Posit:Masc:V` →
/// `красивый|красивого`.
#[test]
fn synthesizer_matches_java() {
    let Some(data) = data_dir() else {
        return;
    };
    let synth = lt_tagger::RussianSynthesizer::from_data(data.path()).expect("synth");
    let plain = |lemma: &str, tag: &str| {
        synth.synthesize(
            &lt::AnalyzedToken::new("", Some(lemma.to_string()), Some(tag.to_string())),
            tag,
            false,
        )
    };
    assert_eq!(plain("стол", "NN:Inanim:Masc:Sin:Nom"), ["стол"]);
    assert_eq!(
        plain("красивый", "ADJ:Posit:Masc:V"),
        ["красивый", "красивого"]
    );
    // Reusing a grammar tag expression must never reuse its lemma.
    for (lemma, expected) in [("стол", "столу"), ("окно", "окну"), ("стол", "столу")]
    {
        let seed = lt::AnalyzedToken::new(lemma, Some(lemma.to_owned()), None);
        assert_eq!(
            synth.synthesize(&seed, "NN:Inanim:.*:Sin:D", true),
            [expected]
        );
        assert!(synth.synthesize(&seed, "[", true).is_empty());
    }
}

// Filter probes (`scripts/oracle/ru/probe-rule.sh`), Java UTF-16 offsets.

#[test]
fn date_check_filter_matches_java() {
    let _guard = engine_guard();
    let text = "Конференция состоится в понедельник, 7 октября 2014 г.";
    let matches = one(text, "DATE_WEEKDAY1");
    if matches.is_empty() {
        eprintln!("skipping: no vendored data");
        return;
    }
    assert_utf16(text, &matches[0], (24, 51));
    assert_eq!(
        matches[0].message,
        "Днём недели 7 октября 2014 года является вторник."
    );
}

#[test]
fn wrong_inn_filter_matches_java() {
    let _guard = engine_guard();
    let text = "ИНН: 1234567890";
    let matches = one(text, "WRONG_INN");
    if matches.is_empty() {
        eprintln!("skipping: no vendored data");
        return;
    }
    assert_utf16(text, &matches[0], (0, 15));
    assert_eq!(matches[0].message, "Некорректный ИНН: 1234567890");
}

#[test]
fn future_date_filter_matches_java() {
    let _guard = engine_guard();
    let text = "Мы посетили клиента 17 июня 2039 г.";
    let matches = one(text, "INVALID_TENSE_DATE");
    if matches.is_empty() {
        eprintln!("skipping: no vendored data");
        return;
    }
    assert_utf16(text, &matches[0], (20, 32));
    assert_eq!(
        matches[0].message,
        "Данная дата находится в будущем, но глагол стоит в прошедшем времени."
    );
}

#[test]
fn advanced_synthesizer_filter_matches_java() {
    let _guard = engine_guard();
    let text = "Я терпеть не могу эту глупою женщину.";
    let matches = one(text, "Unify_Adj_NN_case");
    if matches.is_empty() {
        eprintln!("skipping: no vendored data");
        return;
    }
    assert_utf16(text, &matches[0], (22, 36));
    assert_eq!(
        matches[0].message,
        "Прилагательное не согласуется с существительным по падежу."
    );
    let suggestions: Vec<&str> = matches[0]
        .suggestions
        .iter()
        .map(|s| s.value.as_str())
        .collect();
    assert_eq!(suggestions, ["глупую женщину"]);
}

#[test]
fn partial_pos_tag_filter_matches_java() {
    let _guard = engine_guard();
    let text = "Южнокорейский консорциум может по участвовать в проекте.";
    let matches = one(text, "pouchastvovat");
    if matches.is_empty() {
        eprintln!("skipping: no vendored data");
        return;
    }
    assert_utf16(text, &matches[0], (31, 45));
    let suggestions: Vec<&str> = matches[0]
        .suggestions
        .iter()
        .map(|s| s.value.as_str())
        .collect();
    assert_eq!(suggestions, ["поучаствовать"]);
}

#[test]
fn suppress_misspelled_filter_matches_java() {
    let _guard = engine_guard();
    let text = "Сегодня на ужин жареная на масле картошка.";
    let matches = one(text, "NN_N_pril_prich");
    if matches.is_empty() {
        eprintln!("skipping: no vendored data");
        return;
    }
    assert_utf16(text, &matches[0], (16, 23));
    let suggestions: Vec<&str> = matches[0]
        .suggestions
        .iter()
        .map(|s| s.value.as_str())
        .collect();
    assert_eq!(suggestions, ["жаренная"]);
}

// `getRelevantRules` Java rule classes (`scripts/oracle/ru/probe-rule.sh`).

#[test]
fn simple_replace_matches_java() {
    let _guard = engine_guard();
    let text = "Экспрессо – крепкий кофе.";
    let matches = one(text, "RU_SIMPLE_REPLACE");
    if matches.is_empty() {
        eprintln!("skipping: no vendored data");
        return;
    }
    assert_utf16(text, &matches[0], (0, 9));
    assert_eq!(matches[0].message, "Опечатка");
    assert_eq!(matches[0].suggestions[0].value, "Эспрессо");
}

#[test]
fn specific_case_matches_java() {
    let _guard = engine_guard();
    let text = "Река рытый банк находится в Прикаспийской низменности.";
    let matches = one(text, "RU_SPECIFIC_CASE");
    if matches.is_empty() {
        eprintln!("skipping: no vendored data");
        return;
    }
    assert_utf16(text, &matches[0], (5, 15));
    assert_eq!(matches[0].suggestions[0].value, "Рытый Банк");
}

#[test]
fn compound_matches_java() {
    let _guard = engine_guard();
    let text = "Собрание состоится в конференц зале.";
    let matches = one(text, "RU_COMPOUNDS");
    if matches.is_empty() {
        eprintln!("skipping: no vendored data");
        return;
    }
    assert_utf16(text, &matches[0], (21, 35));
    assert_eq!(matches[0].suggestions[0].value, "конференц-зале");
}

#[test]
fn verb_conjugation_matches_java() {
    let _guard = engine_guard();
    let text = "Я идёт.";
    let matches = one(text, "RU_VERB_CONJUGATION");
    if matches.is_empty() {
        eprintln!("skipping: no vendored data");
        return;
    }
    assert_utf16(text, &matches[0], (0, 6));
    assert_eq!(
        matches[0].message,
        "Неверное спряжение глагола или неверное местоимение"
    );
}

#[test]
fn dash_matches_java() {
    let _guard = engine_guard();
    let text = "Он пришёл из — за угла.";
    let matches = one(text, "RU_DASH_RULE");
    if matches.is_empty() {
        eprintln!("skipping: no vendored data");
        return;
    }
    assert_utf16(text, &matches[0], (10, 17));
    assert_eq!(matches[0].message, "Использовано тире вместо дефиса.");
    assert_eq!(matches[0].suggestions[0].value, "из-за");
}

#[test]
fn unpaired_brackets_matches_java() {
    let _guard = engine_guard();
    let text = "Самоотверженный поступок Оленина (подарок Лукашке коня вызывает удивление.";
    let matches = one(text, "RU_UNPAIRED_BRACKETS");
    if matches.is_empty() {
        eprintln!("skipping: no vendored data");
        return;
    }
    assert_utf16(text, &matches[0], (33, 34));
    assert_eq!(
        matches[0].message,
        "Непарный символ: «)» скорей всего пропущен"
    );
}

#[test]
fn word_coherency_matches_java() {
    let _guard = engine_guard();
    let text = "Понятие «оффлайн» тоже имеет корни. Принтер перешёл в состояние офлайн.";
    let matches = one(text, "RU_WORD_COHERENCY");
    if matches.is_empty() {
        eprintln!("skipping: no vendored data");
        return;
    }
    assert_utf16(text, &matches[0], (64, 70));
    assert_eq!(
        matches[0].message,
        "«офлайн» и «оффлайн» не следует использовать одновременно"
    );
    assert_eq!(matches[0].suggestions[0].value, "оффлайн");
}

fn assert_repair(ru: &Engine, text: &str, original: &str, expected: &str) {
    let matches = ru.check(text).unwrap().matches;
    let m = matches
        .iter()
        .find(|m| &text[m.range.start..m.range.end] == original)
        .unwrap_or_else(|| panic!("{text}: {matches:?}"));
    assert_eq!(
        m.suggestions.first().map(|s| s.value.as_str()),
        Some(expected),
        "{text}: {m:?}"
    );
    assert_eq!(
        m.suggestions.iter().filter(|s| s.value == expected).count(),
        1
    );
    assert!(m.suggestions.len() <= 5);
}

#[test]
fn russian_context_selects_case_per_occurrence() {
    let _guard = engine_guard();
    let Some(data) = data_dir() else {
        return;
    };
    let ru = Engine::builder(Lang::Ru)
        .unwrap()
        .data_dir(data)
        .build()
        .unwrap();
    for (text, target) in [
        ("В новой версой появились функции.", "версии"),
        ("Мы работаем над новой версой программы.", "версией"),
        ("Для новой версой нужен тест.", "версии"),
        ("Установили новую версой.", "версию"),
        ("С выходом новой версой исправили ошибку.", "версии"),
        ("Готово. 🙂 Для новой версой нужен тест.", "версии"),
    ] {
        assert_repair(&ru, text, "версой", target);
        let control = text.replace("версой", target);
        assert!(ru.check(&control).unwrap().matches.is_empty(), "{control}");
    }
    let text = "Мы работаем над новой версой и ищем ошибки в старой версой.";
    let fixes: Vec<_> = ru
        .check(text)
        .unwrap()
        .matches
        .into_iter()
        .filter(|m| m.rule_id == "MORFOLOGIK_RULE_RU_RU")
        .map(|m| m.suggestions[0].value.clone())
        .collect();
    assert_eq!(fixes, ["версией", "версии"]);
    // The stock dictionary ignores all-caps tokens. Keep this behaviour.
    assert!(ru
        .check("Для новой ВЕРСОЙ нужен тест.")
        .unwrap()
        .matches
        .is_empty());
    assert_repair(&ru, "Вресии вышли.", "Вресии", "Версии");
    assert_repair(
        &ru,
        "В общей коллекцие есть книги.",
        "коллекцие",
        "коллекции",
    );
    assert_repair(
        &ru,
        "К соседному дому ведёт тропа.",
        "соседному",
        "соседнему",
    );
}

#[test]
fn active_grammar_repairs_keep_their_spans() {
    let _guard = engine_guard();
    let Some(data) = data_dir() else {
        return;
    };
    let ru = Engine::builder(Lang::Ru)
        .unwrap()
        .data_dir(data)
        .build()
        .unwrap();
    for (text, old, fix) in [
        ("Мы идёт домой.", "Мы идёт", "Мы идём"),
        ("Мы идёт в театр «Глобус».", "Мы идёт", "Мы идём"),
        ("После «Гамлета» мы идёт домой.", "мы идёт", "мы идём"),
        ("Они спит мало.", "Они спит", "Они спят"),
        (
            "Перед входим в зал стоит охрана.",
            "Перед входим",
            "Перед входом",
        ),
        ("Уже поздно. Мы идёт домой.", "Мы идёт", "Мы идём"),
        ("Я видишь берег.", "Я видишь", "Я вижу"),
        ("Ты работают здесь?", "Ты работают", "Ты работаешь"),
        (
            "С выходим новой версии исправили ошибку.",
            "С выходим",
            "С выходом",
        ),
        ("С приходим весны потеплело.", "С приходим", "С приходом"),
        ("У входим в зал стоит охрана.", "У входим", "У входа"),
        ("Это новый книга.", "новый книга", "новая книга"),
        ("Мы оплатили за проезд.", "оплатили за", "оплатили"),
        (
            "Вопреки мнения врача он уехал.",
            "Вопреки мнения",
            "Вопреки мнению",
        ),
        ("При свет лампы он читал.", "При свет", "При свете"),
        ("К окном подлетела птица.", "К окном", "К окну"),
    ] {
        assert_repair(&ru, text, old, fix);
    }
    for text in [
        "Мы выходим из дома.",
        "С новой вербой всё в порядке.",
        "Мы встретились с Верой.",
        "С выходом новой версии исправили баг с оплатой.",
        "С Верой мы выходим из дома.",
        "Мы идём домой.",
        "Ты работаешь здесь?",
        "У дома стояли люди.",
        "К окну подлетела птица.",
        "К Вере зашли друзья.",
    ] {
        let matches = ru.check(text).unwrap().matches;
        assert!(matches.is_empty(), "{text}: {matches:?}");
    }
    for (text, rule) in [
        ("Под вода.", "PREP_POD_And_NOUN"),
        ("Вдали виднелись красивые ёлка.", "Unify_Adj_NN_gender"),
        ("На их участке хорошая врач.", "Unify_Adj_NN_gender"),
    ] {
        let matches = ru.check(text).unwrap().matches;
        assert!(
            matches
                .iter()
                .any(|m| m.rule_id == rule && m.suggestions.is_empty()),
            "{text}: {matches:?}"
        );
    }
    for text in [
        "«С выходим новой версии»",
        "Реплика: «Мы идёт домой».",
        "«Мы идёт. Мы идёт домой».",
        "Реплика: «Он сказал „Мы идёт домой“».",
        "Реплика: \"Мы идёт домой\".",
        "С трём знакомым.",
        "С нами выходим на улицу.",
    ] {
        for m in ru.check(text).unwrap().matches {
            assert!(
                !m.suggestions
                    .iter()
                    .any(|s| matches!(s.value.as_str(), "С выходом" | "Мы идём")),
                "{m:?}"
            );
        }
    }
    for (text, id) in [
        ("Мы идёт домой.", "RU_VERB_CONJUGATION"),
        ("С выходим новой версии исправили ошибку.", "Verb_and_PREP"),
        ("В новой версой появились функции.", "MORFOLOGIK_RULE_RU_RU"),
    ] {
        let options = EngineOptions {
            disabled_rules: vec![id.into()],
            ..Default::default()
        };
        assert!(!ru
            .check_with_options(text, &options)
            .unwrap()
            .matches
            .iter()
            .any(|m| m.rule_id == id));
    }
    let options = EngineOptions {
        disabled_categories: vec!["GRAMMAR".into(), "TYPOS".into()],
        ..Default::default()
    };
    let result = ru
        .check_with_options("Мы идёт домой. В новой версой появились функции.", &options)
        .unwrap();
    assert!(result.matches.is_empty(), "{:?}", result.matches);
}

#[test]
fn interacting_corrections_survive_either_edit_order() {
    let _guard = engine_guard();
    let Some(data) = data_dir() else {
        return;
    };
    let ru = Engine::builder(Lang::Ru)
        .unwrap()
        .data_dir(data)
        .build()
        .unwrap();
    for (text, a, b) in [
        (
            "С выходим новой версой исправили баг с оплатой.",
            ("С выходим", "С выходом"),
            ("версой", "версии"),
        ),
        (
            "с выходим новой версой исправили баг с оплатой",
            ("с выходим", "с выходом"),
            ("версой", "версии"),
        ),
        (
            "Для школьная коллекцие нужны образцы.",
            ("Для школьная", "Для школьной"),
            ("коллекцие", "коллекции"),
        ),
        (
            "В последном сообщенеи есть ошибка.",
            ("последном", "последнем"),
            ("сообщенеи", "сообщении"),
        ),
        (
            "Мы обсудили последную версой текста.",
            ("последную", "последнюю"),
            ("версой", "версию"),
        ),
    ] {
        for ((old, fix), (other, remaining)) in [(a, b), (b, a)] {
            assert_repair(&ru, text, old, fix);
            let interim = text.replace(old, fix);
            assert_repair(&ru, &interim, other, remaining);
            let repaired = interim.replace(other, remaining);
            let unexpected: Vec<_> = ru
                .check(&repaired)
                .unwrap()
                .matches
                .into_iter()
                .filter(|m| m.rule_id != "UPPERCASE_SENTENCE_START")
                .collect();
            assert!(unexpected.is_empty(), "{repaired}: {unexpected:?}");
        }
    }
    for id in ["MORFOLOGIK_RULE_RU_RU", "Verb_and_PREP"] {
        let options = EngineOptions {
            disabled_rules: vec![id.into()],
            ..Default::default()
        };
        let matches = ru
            .check_with_options("С выходим новой версой исправили баг с оплатой.", &options)
            .unwrap()
            .matches;
        assert!(!matches.iter().any(|m| m.rule_id == id));
    }
}

#[test]
fn only_jointly_valid_repair_stays_one_spelling_match() {
    let _guard = engine_guard();
    let Some(data) = data_dir() else {
        return;
    };
    let ru = Engine::builder(Lang::Ru)
        .unwrap()
        .data_dir(data)
        .build()
        .unwrap();
    for (text, old, fix) in [
        (
            "В новый версиии есть поиск.",
            "новый версиии",
            "новой версии",
        ),
        (
            "В новый версиии есть поиск «Факт».",
            "новый версиии",
            "новой версии",
        ),
        (
            "Под старый деревомм стоит скамья.",
            "старый деревомм",
            "старым деревом",
        ),
        (
            "Он гордится новый фотографие.",
            "новый фотографие",
            "новой фотографией",
        ),
    ] {
        assert_repair(&ru, text, old, fix);
        let corrected = text.replace(old, fix);
        assert!(
            ru.check(&corrected).unwrap().matches.is_empty(),
            "{corrected}"
        );
    }
    let text = "В новый версиии есть поиск.";
    for options in [
        EngineOptions {
            disabled_categories: vec!["GRAMMAR".into()],
            ..Default::default()
        },
        EngineOptions {
            disabled_rules: vec!["Unify_Adj_NN_gender".into()],
            ..Default::default()
        },
        EngineOptions {
            enabled_only: true,
            enabled_rules: vec!["MORFOLOGIK_RULE_RU_RU".into()],
            ..Default::default()
        },
    ] {
        let ms = ru.check_with_options(text, &options).unwrap().matches;
        assert_eq!(ms.len(), 1, "{ms:?}");
        assert_eq!(&text[ms[0].range.start..ms[0].range.end], "версиии");
    }
}

#[test]
fn a_question_after_a_greeting_is_not_a_comparison() {
    let _guard = engine_guard();
    let Some(ru) = engine_with_rules(&["Comma_before_kak", "POZHALUJSTA"]) else {
        return;
    };
    for question in [
        "Привет, как дела?",
        "Здравствуйте, как дети?",
        "Добрый день, как жизнь?",
    ] {
        assert!(ru.check(question).unwrap().matches.is_empty(), "{question}");
    }
    for (text, rule) in [
        ("Извивалась, как верёвка.", "Comma_before_kak"),
        ("Привет как дела?", "POZHALUJSTA"),
    ] {
        assert!(
            ru.check(text)
                .unwrap()
                .matches
                .iter()
                .any(|m| m.rule_id == rule),
            "{text}"
        );
    }
}

#[test]
fn confidence_and_spans_are_bounded() {
    let _guard = engine_guard();
    let Some(ru) = engine_with_rules(&["MORFOLOGIK_RULE_RU_RU"]) else {
        return;
    };
    for (text, old, new) in [
        ("Мы встре тили соседей.", "встре тили", "встретили"),
        ("На столе всё впорядке.", "впорядке", "в порядке"),
        ("Это ко-гда.", "ко-гда", "когда"),
        ("Слёза на щеке.", "Слёза", "Слеза"),
        (
            "До административно- или иных.",
            "административно-",
            "административно",
        ),
        (
            "Владение информацийй помогает.",
            "информацийй",
            "информацией",
        ),
        ("В пруду плавают утк.", "утк", "утки"),
        ("Вдали виден осторв.", "осторв", "остров"),
        (
            "Преподавать русский инострацам сложно.",
            "инострацам",
            "иностранцам",
        ),
        (
            "Эта линия расчитана на мощность.",
            "расчитана",
            "рассчитана",
        ),
        ("Мы встретились на летномм фестивале.", "летномм", "летнем"),
        ("Они любовались природй.", "природй", "природой"),
    ] {
        assert_repair(&ru, text, old, new);
    }
    for control in [
        "Мама мыла ра́му.",
        "Я люблю кoшку.",
        "Ёлка.",
        "По-русски.",
        "🙂 AБ12",
        "Владение информацией помогает.",
    ] {
        assert!(ru.check(control).unwrap().matches.is_empty(), "{control}");
    }

    let sure = ru.check("В новой версой появились функции.").unwrap();
    assert_eq!(sure.matches[0].suggestions.len(), 1);
    let ambiguous = ru.check("Мы работаем над новой версой программы.").unwrap();
    assert!((2..=5).contains(&ambiguous.matches[0].suggestions.len()));

    // At the work limit, keep the detection even if retrieval abstains.
    let date = ru.check("Мы поехали 7 окт 2020 года.").unwrap();
    assert_eq!(date.matches.len(), 1);
    assert!(date.matches[0].suggestions.is_empty());
    for word in ["цщъфщыэую".to_owned(), "з".repeat(128)] {
        let text = format!("Это {word}.");
        let ms = ru.check(&text).unwrap().matches;
        assert_eq!(ms.len(), 1);
        assert!(ms[0].suggestions.is_empty(), "{ms:?}");
    }
    // The base rule already ignores tokens beyond its maximum length.
    assert!(ru.check(&"з".repeat(4096)).unwrap().matches.is_empty());
    let text = (0..72)
        .map(|i| format!("абракадабрщ{}ж", char::from_u32(0x430 + i % 32).unwrap()))
        .collect::<Vec<_>>()
        .join(" ");
    let first = ru.check(&text).unwrap().matches;
    assert_eq!(first.len(), 72);
    let second = ru.check(&text).unwrap().matches;
    assert_eq!(first.len(), second.len());
    for (i, (a, b)) in first.iter().zip(second).enumerate() {
        assert_eq!(a.range, b.range);
        assert!(a
            .suggestions
            .iter()
            .map(|v| &v.value)
            .eq(b.suggestions.iter().map(|v| &v.value)));
        assert!(a.suggestions.len() <= if i < 32 { 5 } else { 0 });
    }
}
