//! `Secret<T>` as it behaves today: redacted `Debug`, explicit `expose`, value equality, and serde
//! that reads and writes the plain value (credential sealing depends on that).

use relay::secret::Secret;
use serde::{Deserialize, Serialize};

const VALUE: &str = "hunter2-very-secret";

/// A type with no `Debug`: the redaction must not need one.
struct Opaque(#[allow(dead_code)] u32);

#[test]
fn debug_prints_a_fixed_marker_and_never_the_value() {
    let secret = Secret::new(VALUE.to_string());
    let shown = format!("{secret:?}");
    assert_eq!(shown, "Secret([redacted])");
    assert!(!shown.contains(VALUE));
    assert_eq!(format!("{secret:#?}"), "Secret([redacted])");
}

#[test]
fn debug_does_not_need_the_wrapped_type_to_be_debug() {
    assert_eq!(
        format!("{:?}", Secret::new(Opaque(7))),
        "Secret([redacted])"
    );
}

#[test]
fn a_secret_inside_a_derived_debug_stays_redacted() {
    #[derive(Debug)]
    #[allow(dead_code)] // read only through Debug, which is the point of the test
    struct Holder {
        token: Secret<String>,
        refresh: Option<Secret<String>>,
    }
    let holder = Holder {
        token: Secret::from(VALUE),
        refresh: Some(Secret::from(VALUE)),
    };
    let shown = format!("{holder:?}");
    assert!(!shown.contains(VALUE), "{shown}");
    assert_eq!(shown.matches("Secret([redacted])").count(), 2, "{shown}");
}

#[test]
fn expose_and_into_inner_return_the_value() {
    let secret = Secret::new(VALUE.to_string());
    assert_eq!(secret.expose(), VALUE);
    assert_eq!(secret.into_inner(), VALUE);
}

#[test]
fn equality_compares_the_wrapped_values() {
    let a = Secret::new("one".to_string());
    assert_eq!(a, Secret::new("one".to_string()));
    assert_ne!(a, Secret::new("two".to_string()));
    let copy = a.clone();
    assert_eq!(a, copy);
    assert_eq!(copy.expose(), "one");
}

#[test]
fn it_is_built_from_a_string_or_a_str() {
    let from_string = Secret::from(VALUE.to_string());
    let from_str = Secret::from(VALUE);
    assert_eq!(from_string, from_str);
    assert_eq!(from_str.expose(), VALUE);
}

#[test]
fn serde_writes_the_plain_value() {
    let json = serde_json::to_string(&Secret::from(VALUE)).expect("serialises");
    assert_eq!(json, format!("\"{VALUE}\""));
    let list = serde_json::to_string(&Secret::new(vec![1u8, 2, 3])).expect("serialises");
    assert_eq!(list, "[1,2,3]");
}

#[test]
fn serde_reads_the_plain_value() {
    let secret: Secret<String> = serde_json::from_str(&format!("\"{VALUE}\"")).expect("reads");
    assert_eq!(secret.expose(), VALUE);
    let number: Secret<u32> = serde_json::from_str("42").expect("reads");
    assert_eq!(*number.expose(), 42);
}

#[test]
fn serde_passes_the_wrapped_types_errors_through() {
    assert!(serde_json::from_str::<Secret<u32>>("\"not a number\"").is_err());
    assert!(serde_json::from_str::<Secret<String>>("12").is_err());
}

#[test]
fn a_struct_with_secrets_round_trips_through_serde() {
    #[derive(Serialize, Deserialize, PartialEq, Debug)]
    struct Sealed {
        access: Secret<String>,
        refresh: Option<Secret<String>>,
    }
    let sealed = Sealed {
        access: Secret::from("a"),
        refresh: None,
    };
    let json = serde_json::to_string(&sealed).expect("serialises");
    assert_eq!(json, r#"{"access":"a","refresh":null}"#);
    let back: Sealed = serde_json::from_str(&json).expect("reads");
    assert_eq!(back, sealed);
}
