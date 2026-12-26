//! English-specific evidence on top of the shared correction shortlist.
use lt::{DataDir, Engine, EngineOptions, Lang};

fn spelling(engine: &Engine, id: &str, text: &str) -> Vec<(String, String)> {
    engine
        .check(text)
        .unwrap()
        .matches
        .into_iter()
        .filter(|m| m.rule_id == id)
        .map(|m| {
            (
                text[m.range.start..m.range.end].to_owned(),
                m.suggestions
                    .first()
                    .expect("expected a spelling suggestion")
                    .value
                    .clone(),
            )
        })
        .collect()
}

#[test]
fn english_context_respects_variant_and_rule_ownership() {
    let Ok(data) = DataDir::discover() else {
        return;
    };
    for (locale, id, other, local) in [
        ("en-US", "MORFOLOGIK_RULE_EN_US", "colour", "color"),
        ("en-GB", "MORFOLOGIK_RULE_EN_GB", "color", "colour"),
    ] {
        let en = Engine::builder(Lang::En)
            .unwrap()
            .variant(locale)
            .data_dir(data.clone())
            .build()
            .unwrap();
        for (text, bad, good) in [
            ("She drivv to work.", "drivv", "drives"),
            ("He can startz now.", "startz", "start"),
            ("This machine workz well.", "workz", "works"),
            ("Both machines workz fine.", "workz", "work"),
            ("I need a bookk.", "bookk", "book"),
            ("I need several bookk.", "bookk", "books"),
            ("She studyy English.", "studyy", "studies"),
            ("They studyy English.", "studyy", "study"),
            ("I found one berryy.", "berryy", "berry"),
            ("I found several berryy.", "berryy", "berries"),
            ("Both cityy need more buses.", "cityy", "cities"),
            ("🙂 She singz here.", "singz", "sings"),
            ("We will attened school.", "attened", "attend"),
            ("She has wone the race.", "wone", "won"),
            ("Yesterday he walkd home.", "walkd", "walked"),
            ("I buyed a sandwich.", "buyed", "bought"),
        ] {
            assert_eq!(
                spelling(&en, id, text),
                [(bad.to_owned(), good.to_owned())],
                "{locale} {text}"
            );
            assert!(
                spelling(&en, id, &text.replace(bad, good)).is_empty(),
                "{text}"
            );
        }
        // Spelling results can be cached, final ranking belongs to the sentence.
        for _ in 0..2 {
            assert_eq!(
                spelling(&en, id, "She walkk to school. We walkk to the shop."),
                [
                    ("walkk".into(), "walks".into()),
                    ("walkk".into(), "walk".into())
                ]
            );
        }
        // The right match includes the original neighbour. Both edits
        // must be safe to apply independently.
        for (text, expected) in [
            (
                "A teacherr helpp us with science.",
                vec![("teacherr", "teacher"), ("helpp us", "helps us")],
            ),
            (
                "A teacher helpp us with science.",
                vec![("helpp us", "helps us")],
            ),
            (
                "A teacherr helps us with science.",
                vec![("teacherr", "teacher")],
            ),
        ] {
            assert_eq!(
                spelling(&en, id, text),
                expected
                    .into_iter()
                    .map(|(a, b)| (a.into(), b.into()))
                    .collect::<Vec<_>>(),
                "{locale} {text}"
            );
        }
        let variant = format!("The {other} is red.");
        assert_eq!(
            spelling(&en, id, &variant),
            [(other.to_owned(), local.to_owned())]
        );
        for control in [
            "A teacher helps us with science.",
            "He likes to go for a walk.",
            "We love New York.",
            "This is a well-known fact.",
        ] {
            assert!(spelling(&en, id, control).is_empty(), "{locale} {control}");
        }
        for options in [
            EngineOptions {
                disabled_rules: vec![id.into()],
                ..Default::default()
            },
            EngineOptions {
                disabled_categories: vec!["TYPOS".into()],
                ..Default::default()
            },
        ] {
            assert!(en
                .check_with_options("She singz here.", &options)
                .unwrap()
                .matches
                .iter()
                .all(|m| m.rule_id != id));
        }
        if locale == "en-US" {
            assert_eq!(spelling(&en, id, "I bought 16 kgs.")[0].1, "kg");
            let list = en
                .check("This is a lst of words.")
                .unwrap()
                .matches
                .into_iter()
                .find(|m| m.rule_id == id)
                .unwrap();
            assert!(list.suggestions.len() <= 5);
            assert!(list.suggestions.iter().any(|s| s.value == "list"));
        }
    }
}

#[test]
fn repetition_distance_crosses_sentence_worker_boundaries() {
    let Ok(data) = DataDir::discover() else {
        return;
    };
    let engine = Engine::builder(Lang::En)
        .unwrap()
        .data_dir(data)
        .build()
        .unwrap();
    let options = EngineOptions {
        enabled_only: true,
        enabled_rules: vec!["REP_THANK_YOU_FOR".into()],
        ..Default::default()
    };

    // The two occurrences straddle the middle of a 32-sentence document.
    // Moving the first to the start puts the second beyond 60 tokens.
    for (first, expected) in [(15, true), (0, false)] {
        let mut parts = vec!["The book is on the table."; 32];
        parts[first] = "Thank you for the gift.";
        parts[16] = "Thank you for the letter.";
        let text = parts.join(" ");
        let result = engine.check_with_options(&text, &options).unwrap();
        assert_eq!(result.sentences.len(), parts.len());
        assert_eq!(result.matches.len(), usize::from(expected));
        if expected {
            let m = &result.matches[0];
            assert_eq!(m.rule_id, "REP_THANK_YOU_FOR");
            assert_eq!(m.range.start, text.rfind("Thank you").unwrap());
        }
    }
}
