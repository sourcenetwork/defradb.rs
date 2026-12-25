use crypto::PrivateKey;
use query::QueryLimits;

use crate::stream::signing::{check_start, SessionStart, StartRefusal};

const CREATE: &str = r#"mutation { add_User(input: {name: "Ann"}) { _docID } }"#;

struct Caller {
    key_hex: String,
    did: identity::Did,
}

fn caller() -> Caller {
    let private = crypto::generate_ed25519().unwrap();
    let key_hex = hex::encode(private.public_key().raw());
    let public = crypto::public_key_from_string(crypto::KeyType::Ed25519, &key_hex).unwrap();
    Caller {
        did: identity::Did::new(public.did().unwrap()).unwrap(),
        key_hex,
    }
}

fn start(query: &str, key: &str) -> SessionStart {
    SessionStart {
        query: query.to_owned(),
        operation_name: None,
        variables: None,
        txn_id: None,
        public_key_hex: key.to_owned(),
    }
}

fn check(start: &SessionStart, caller: &Caller) -> Result<(), StartRefusal> {
    check_start(start, &caller.did, QueryLimits::default()).map(|_| ())
}

#[test]
fn a_start_is_taken_for_the_caller_whose_key_it_names() {
    let ann = caller();
    assert_eq!(check(&start(CREATE, &ann.key_hex), &ann), Ok(()));
}

#[test]
fn a_start_is_refused_for_its_request_before_its_key_and_its_key_before_its_caller() {
    let (ann, bob) = (caller(), caller());
    for query in [
        "query { User { name } }",
        r#"mutation { add_User(input: {name: "Ann"}) { _docID } update_User(docID: "bae-1", input: {name: "A"}) { _docID } }"#,
        r#"mutation { update_User(filter: {name: {_eq: "Ann"}}, input: {name: "A"}) { _docID } }"#,
    ] {
        assert_eq!(
            check(&start(query, "not hex"), &ann),
            Err(StartRefusal::Mutation),
            "{query}"
        );
    }
    let capitals = [ann.key_hex.to_uppercase(), bob.key_hex.to_uppercase()];
    for key in ["not hex", "abcd", "", &capitals[0], &capitals[1]] {
        assert_eq!(
            check(&start(CREATE, key), &ann),
            Err(StartRefusal::InvalidKey),
            "{key:?}"
        );
    }
    assert_eq!(
        check(&start(CREATE, &bob.key_hex), &ann),
        Err(StartRefusal::NotCallers)
    );
}
