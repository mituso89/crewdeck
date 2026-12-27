use crewdeck_hooks::{Error, SigningKey};
use crewdeck_types::{HookMessageId, SecretText};

const KEY: &str = "whsec_AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
const SHORTEST_KEY: &str = "whsec_AAECAwQFBgcICQoLDA0ODxAREhMUFRYX";
const LONGEST_KEY: &str = "whsec_AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8gISIjJCUmJygpKissLS4vMDEyMzQ1Njc4OTo7PD0+Pw==";
const MESSAGE_ID: &str = "018f3f3c-7f42-7000-8000-000000000001";
const SENT_AT_S: i64 = 1_798_383_845;
const BODY: &str = r#"{"title":"Größe"}"#;

fn key(text: &str) -> Result<SigningKey, Error> {
    SigningKey::parse(&SecretText::new(text.to_owned()))
}

#[test]
fn a_message_carries_the_three_standard_headers() {
    let headers = key(KEY)
        .unwrap()
        .sign(MESSAGE_ID.parse().unwrap(), SENT_AT_S, BODY)
        .unwrap();

    assert_eq!(
        headers.pairs(),
        [
            ("webhook-id", MESSAGE_ID),
            ("webhook-timestamp", "1798383845"),
            (
                "webhook-signature",
                "v1,D4omi1X9Wh4Wt7awNLeOw7hV4DKv5smV0D2xdR4usv0="
            ),
        ]
    );
}

#[test]
fn the_shortest_and_the_longest_key_sign_too() {
    for (text, signature) in [
        (
            SHORTEST_KEY,
            "v1,o9izN77/vrbG1JE90Mb30QrLyzWH0FR7dZOGwnJluV0=",
        ),
        (
            LONGEST_KEY,
            "v1,ZaQR3fzG7eXB7+hDbY+tvg3+sZEEoc894rmyfdaLbB4=",
        ),
    ] {
        let headers = key(text)
            .unwrap()
            .sign(MESSAGE_ID.parse().unwrap(), SENT_AT_S, BODY)
            .unwrap();
        assert_eq!(headers.pairs()[2].1, signature, "{text}");
    }
}

#[test]
fn the_signature_covers_the_id_the_time_and_the_body() {
    let key = key(KEY).unwrap();
    let id: HookMessageId = MESSAGE_ID.parse().unwrap();
    let signature = |id, sent_at_s, body| {
        key.sign(id, sent_at_s, body).unwrap().pairs()[2]
            .1
            .to_owned()
    };
    let original = signature(id, SENT_AT_S, BODY);

    assert_eq!(signature(id, SENT_AT_S, BODY), original);
    assert_ne!(signature(HookMessageId::new(), SENT_AT_S, BODY), original);
    assert_ne!(signature(id, SENT_AT_S + 1, BODY), original);
    assert_ne!(signature(id, SENT_AT_S, "{}"), original);
}

#[test]
fn a_new_key_can_be_saved_and_read_back() {
    let new = SigningKey::generate().unwrap();
    let saved = new.to_secret_text();
    let read = SigningKey::parse(&saved).unwrap();
    let id = HookMessageId::new();

    assert!(saved.reveal().starts_with("whsec_"));
    assert_eq!(saved.reveal().len(), KEY.len());
    assert_eq!(
        read.sign(id, SENT_AT_S, BODY).unwrap(),
        new.sign(id, SENT_AT_S, BODY).unwrap()
    );
}

#[test]
fn every_new_key_is_different() {
    assert_ne!(
        SigningKey::generate().unwrap().to_secret_text(),
        SigningKey::generate().unwrap().to_secret_text()
    );
}

#[test]
fn a_text_that_is_not_a_signing_key_is_refused() {
    assert!(matches!(
        key("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8="),
        Err(Error::KeyPrefix)
    ));
    assert!(matches!(key("whsec_not base64"), Err(Error::KeyEncoding)));
    assert!(matches!(
        key("whsec_AAECAwQFBgcICQoLDA0ODxAREhMUFRY="),
        Err(Error::KeyLength(23))
    ));
    assert!(matches!(
        key(&format!("whsec_{}", "A".repeat(88))),
        Err(Error::KeyLength(66))
    ));
}

#[test]
fn a_key_is_hidden_when_it_is_printed() {
    assert_eq!(format!("{:?}", key(KEY).unwrap()), "SigningKey(hidden)");
}
