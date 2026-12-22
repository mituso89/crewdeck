use crate::tools::{PostCardInput, ShapeInput};

pub const TITLE_MAX_CHARS: usize = 200;
pub const BODY_MAX_BYTES: usize = 65536;
pub const OPTIONS_MIN: usize = 2;
pub const OPTIONS_MAX: usize = 8;
pub const OPTION_ID_MAX_CHARS: usize = 64;
pub const OPTION_LABEL_MAX_CHARS: usize = 120;
pub const REASON_MAX_CHARS: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CardError {
    #[error("title must not be empty")]
    TitleEmpty,
    #[error("title must be at most {TITLE_MAX_CHARS} characters")]
    TitleTooLong,
    #[error("title must be a single line")]
    TitleMultiline,
    #[error("title must not contain control characters")]
    TitleControlChars,
    #[error("bodyHtml must not be empty")]
    BodyEmpty,
    #[error("bodyHtml must be at most {BODY_MAX_BYTES} bytes")]
    BodyTooLarge,
    #[error("bodyHtml must not contain NUL bytes")]
    BodyNul,
    #[error("a decision needs between {OPTIONS_MIN} and {OPTIONS_MAX} options")]
    OptionCount,
    #[error("option id must not be empty")]
    OptionIdEmpty,
    #[error("option id must be at most {OPTION_ID_MAX_CHARS} characters")]
    OptionIdTooLong,
    #[error("option id `{0}` must match [a-z0-9_-]+")]
    OptionIdChars(String),
    #[error("option id `{0}` is duplicated")]
    OptionIdDuplicate(String),
    #[error("option label must not be empty")]
    OptionLabelEmpty,
    #[error("option label must be at most {OPTION_LABEL_MAX_CHARS} characters")]
    OptionLabelTooLong,
    #[error("option label must be a single line")]
    OptionLabelMultiline,
    #[error("option label must not contain control characters")]
    OptionLabelControlChars,
    #[error("option label `{0}` is duplicated")]
    OptionLabelDuplicate(String),
    #[error("at most one option can be recommended")]
    OptionRecommendedMany,
    #[error("reason must not be empty")]
    ReasonEmpty,
    #[error("reason must be at most {REASON_MAX_CHARS} characters")]
    ReasonTooLong,
}

pub fn validate_reason(reason: &str) -> Result<String, CardError> {
    let trimmed = reason.trim();
    if trimmed.is_empty() {
        return Err(CardError::ReasonEmpty);
    }
    if trimmed.chars().count() > REASON_MAX_CHARS {
        return Err(CardError::ReasonTooLong);
    }
    Ok(trimmed.to_owned())
}

pub fn validate(card: &PostCardInput) -> Result<(), CardError> {
    validate_title(&card.title)?;
    validate_body(&card.body_html)?;
    if let ShapeInput::Decision { options } = &card.shape {
        validate_options(options)?;
    }
    Ok(())
}

fn validate_title(title: &str) -> Result<(), CardError> {
    if title.trim().is_empty() {
        return Err(CardError::TitleEmpty);
    }
    if title.chars().count() > TITLE_MAX_CHARS {
        return Err(CardError::TitleTooLong);
    }
    if title.contains(['\n', '\r']) {
        return Err(CardError::TitleMultiline);
    }
    if title.chars().any(char::is_control) {
        return Err(CardError::TitleControlChars);
    }
    Ok(())
}

fn validate_body(body: &str) -> Result<(), CardError> {
    if body.trim().is_empty() {
        return Err(CardError::BodyEmpty);
    }
    if body.len() > BODY_MAX_BYTES {
        return Err(CardError::BodyTooLarge);
    }
    if body.contains('\0') {
        return Err(CardError::BodyNul);
    }
    Ok(())
}

fn validate_options(options: &[crate::tools::DecisionOptionInput]) -> Result<(), CardError> {
    if !(OPTIONS_MIN..=OPTIONS_MAX).contains(&options.len()) {
        return Err(CardError::OptionCount);
    }
    let mut ids = std::collections::HashSet::new();
    let mut labels = std::collections::HashSet::new();
    for option in options {
        let id = &option.id;
        if id.is_empty() {
            return Err(CardError::OptionIdEmpty);
        }
        if id.chars().count() > OPTION_ID_MAX_CHARS {
            return Err(CardError::OptionIdTooLong);
        }
        if !id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
        {
            return Err(CardError::OptionIdChars(id.clone()));
        }
        if !ids.insert(id.as_str()) {
            return Err(CardError::OptionIdDuplicate(id.clone()));
        }
        let label = &option.label;
        if label.trim().is_empty() {
            return Err(CardError::OptionLabelEmpty);
        }
        if label.chars().count() > OPTION_LABEL_MAX_CHARS {
            return Err(CardError::OptionLabelTooLong);
        }
        if label.contains('\n') || label.contains('\r') {
            return Err(CardError::OptionLabelMultiline);
        }
        if label.chars().any(char::is_control) {
            return Err(CardError::OptionLabelControlChars);
        }
        if !labels.insert(label.trim().to_lowercase()) {
            return Err(CardError::OptionLabelDuplicate(label.clone()));
        }
    }
    if options.iter().filter(|option| option.recommended).count() > 1 {
        return Err(CardError::OptionRecommendedMany);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{DecisionOptionInput, PostCardInput, ShapeInput};

    fn note() -> PostCardInput {
        PostCardInput {
            title: "a title".to_owned(),
            body_html: "<p>body</p>".to_owned(),
            shape: ShapeInput::Note,
        }
    }

    fn decision(count: usize) -> PostCardInput {
        with_options(
            (0..count)
                .map(|i| (format!("opt-{i}"), format!("Option {i}")))
                .collect(),
        )
    }

    fn with_options(pairs: Vec<(String, String)>) -> PostCardInput {
        PostCardInput {
            title: "a title".to_owned(),
            body_html: "<p>body</p>".to_owned(),
            shape: ShapeInput::Decision {
                options: pairs
                    .into_iter()
                    .map(|(id, label)| DecisionOptionInput {
                        id,
                        label,
                        recommended: false,
                    })
                    .collect(),
            },
        }
    }

    #[test]
    fn at_most_one_option_can_be_recommended() {
        let recommending = |count: usize| {
            let mut card = decision(3);
            if let ShapeInput::Decision { options } = &mut card.shape {
                for option in options.iter_mut().take(count) {
                    option.recommended = true;
                }
            }
            card
        };
        assert_eq!(validate(&recommending(0)), Ok(()));
        assert_eq!(validate(&recommending(1)), Ok(()));
        assert_eq!(
            validate(&recommending(2)),
            Err(CardError::OptionRecommendedMany)
        );
    }

    #[test]
    fn reason_empty_or_blank_fails() {
        assert_eq!(validate_reason(""), Err(CardError::ReasonEmpty));
        assert_eq!(validate_reason("   "), Err(CardError::ReasonEmpty));
    }

    #[test]
    fn reason_max_chars_boundary() {
        let exact = "x".repeat(REASON_MAX_CHARS);
        assert_eq!(validate_reason(&exact), Ok(exact.clone()));
        let over = "x".repeat(REASON_MAX_CHARS + 1);
        assert_eq!(validate_reason(&over), Err(CardError::ReasonTooLong));
    }

    #[test]
    fn reason_is_trimmed() {
        assert_eq!(validate_reason("  done  "), Ok("done".to_owned()));
    }

    #[test]
    fn valid_note_passes() {
        assert_eq!(validate(&note()), Ok(()));
    }

    #[test]
    fn valid_decision_passes() {
        assert_eq!(validate(&decision(2)), Ok(()));
        assert_eq!(validate(&decision(8)), Ok(()));
    }

    #[test]
    fn title_empty_or_blank_fails() {
        let mut card = note();
        card.title = String::new();
        assert_eq!(validate(&card), Err(CardError::TitleEmpty));
        card.title = "   ".to_owned();
        assert_eq!(validate(&card), Err(CardError::TitleEmpty));
    }

    #[test]
    fn title_max_chars_boundary() {
        let mut card = note();
        card.title = "x".repeat(TITLE_MAX_CHARS);
        assert_eq!(validate(&card), Ok(()));
        card.title = "x".repeat(TITLE_MAX_CHARS + 1);
        assert_eq!(validate(&card), Err(CardError::TitleTooLong));
    }

    #[test]
    fn title_counts_chars_not_bytes() {
        let mut card = note();
        card.title = "\u{1f600}".repeat(TITLE_MAX_CHARS);
        assert_eq!(validate(&card), Ok(()));
        card.title = "\u{1f600}".repeat(TITLE_MAX_CHARS + 1);
        assert_eq!(validate(&card), Err(CardError::TitleTooLong));
    }

    #[test]
    fn title_multiline_fails() {
        let mut card = note();
        card.title = "one\ntwo".to_owned();
        assert_eq!(validate(&card), Err(CardError::TitleMultiline));
    }

    #[test]
    fn title_control_chars_fail() {
        let mut card = note();
        card.title = "a\tb".to_owned();
        assert_eq!(validate(&card), Err(CardError::TitleControlChars));
    }

    #[test]
    fn body_empty_or_blank_fails() {
        let mut card = note();
        card.body_html = String::new();
        assert_eq!(validate(&card), Err(CardError::BodyEmpty));
        card.body_html = "  \n ".to_owned();
        assert_eq!(validate(&card), Err(CardError::BodyEmpty));
    }

    #[test]
    fn body_max_bytes_boundary() {
        let mut card = note();
        card.body_html = "x".repeat(BODY_MAX_BYTES);
        assert_eq!(validate(&card), Ok(()));
        card.body_html = "x".repeat(BODY_MAX_BYTES + 1);
        assert_eq!(validate(&card), Err(CardError::BodyTooLarge));
    }

    #[test]
    fn body_nul_fails() {
        let mut card = note();
        card.body_html = "a\0b".to_owned();
        assert_eq!(validate(&card), Err(CardError::BodyNul));
    }

    #[test]
    fn body_html_is_kept_byte_for_byte() {
        let mut card = note();
        card.body_html = "<script>alert(1)</script><img onerror=x>".to_owned();
        assert_eq!(validate(&card), Ok(()));
    }

    #[test]
    fn option_count_boundary() {
        assert_eq!(validate(&decision(1)), Err(CardError::OptionCount));
        assert_eq!(validate(&decision(2)), Ok(()));
        assert_eq!(validate(&decision(8)), Ok(()));
        assert_eq!(validate(&decision(9)), Err(CardError::OptionCount));
    }

    #[test]
    fn option_id_empty_fails() {
        let card = with_options(vec![
            (String::new(), "A".to_owned()),
            ("b".to_owned(), "B".to_owned()),
        ]);
        assert_eq!(validate(&card), Err(CardError::OptionIdEmpty));
    }

    #[test]
    fn option_id_max_chars_boundary() {
        let card = with_options(vec![
            ("a".repeat(OPTION_ID_MAX_CHARS), "A".to_owned()),
            ("b".to_owned(), "B".to_owned()),
        ]);
        assert_eq!(validate(&card), Ok(()));
        let card = with_options(vec![
            ("a".repeat(OPTION_ID_MAX_CHARS + 1), "A".to_owned()),
            ("b".to_owned(), "B".to_owned()),
        ]);
        assert_eq!(validate(&card), Err(CardError::OptionIdTooLong));
    }

    #[test]
    fn option_id_charset() {
        let card = with_options(vec![
            ("abc-xyz_019".to_owned(), "A".to_owned()),
            ("b".to_owned(), "B".to_owned()),
        ]);
        assert_eq!(validate(&card), Ok(()));
        for bad in ["ABC", "a b", "a.b", "a/b"] {
            let card = with_options(vec![
                (bad.to_owned(), "A".to_owned()),
                ("b".to_owned(), "B".to_owned()),
            ]);
            assert_eq!(
                validate(&card),
                Err(CardError::OptionIdChars(bad.to_owned()))
            );
        }
    }

    #[test]
    fn option_id_duplicate_fails() {
        let card = with_options(vec![
            ("same".to_owned(), "A".to_owned()),
            ("same".to_owned(), "B".to_owned()),
        ]);
        assert_eq!(
            validate(&card),
            Err(CardError::OptionIdDuplicate("same".to_owned()))
        );
    }

    #[test]
    fn option_label_empty_fails() {
        let card = with_options(vec![
            ("a".to_owned(), "  ".to_owned()),
            ("b".to_owned(), "B".to_owned()),
        ]);
        assert_eq!(validate(&card), Err(CardError::OptionLabelEmpty));
    }

    #[test]
    fn option_label_max_chars_boundary() {
        let card = with_options(vec![
            ("a".to_owned(), "x".repeat(OPTION_LABEL_MAX_CHARS)),
            ("b".to_owned(), "B".to_owned()),
        ]);
        assert_eq!(validate(&card), Ok(()));
        let card = with_options(vec![
            ("a".to_owned(), "x".repeat(OPTION_LABEL_MAX_CHARS + 1)),
            ("b".to_owned(), "B".to_owned()),
        ]);
        assert_eq!(validate(&card), Err(CardError::OptionLabelTooLong));
    }

    #[test]
    fn option_label_multiline_fails() {
        let card = with_options(vec![
            ("a".to_owned(), "one\ntwo".to_owned()),
            ("b".to_owned(), "B".to_owned()),
        ]);
        assert_eq!(validate(&card), Err(CardError::OptionLabelMultiline));
    }

    #[test]
    fn option_label_control_chars_fail() {
        let card = with_options(vec![
            ("a".to_owned(), "a\u{7}b".to_owned()),
            ("b".to_owned(), "B".to_owned()),
        ]);
        assert_eq!(validate(&card), Err(CardError::OptionLabelControlChars));
    }

    #[test]
    fn option_label_duplicate_case_insensitive_after_trim() {
        let card = with_options(vec![
            ("a".to_owned(), "Ship it".to_owned()),
            ("b".to_owned(), "  ship IT ".to_owned()),
        ]);
        assert_eq!(
            validate(&card),
            Err(CardError::OptionLabelDuplicate("  ship IT ".to_owned()))
        );
    }
}
