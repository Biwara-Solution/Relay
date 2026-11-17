//! PKCE verifiers and challenges (RFC 7636).

use std::collections::HashSet;

use relay::oauth::Pkce;

#[test]
fn the_rfc_7636_appendix_b_vector() {
    let pkce = Pkce::from_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
    assert_eq!(
        pkce.challenge,
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
    assert_eq!(
        pkce.verifier.expose(),
        "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"
    );
}

#[test]
fn a_generated_verifier_has_a_legal_length_and_alphabet() {
    for _ in 0..200 {
        let pkce = Pkce::generate();
        let verifier = pkce.verifier.expose();
        assert!((43..=128).contains(&verifier.len()), "{}", verifier.len());
        assert!(
            verifier
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~')),
            "{verifier}"
        );
        assert_eq!(Pkce::from_verifier(verifier).challenge, pkce.challenge);
        assert!(!pkce.challenge.contains('='));
        assert!(!pkce.challenge.contains('+') && !pkce.challenge.contains('/'));
        assert_eq!(pkce.challenge.len(), 43);
    }
}

#[test]
fn a_thousand_verifiers_are_all_different() {
    let seen: HashSet<String> = (0..1000)
        .map(|_| Pkce::generate().verifier.expose().clone())
        .collect();
    assert_eq!(seen.len(), 1000);
}

#[test]
fn the_debug_of_a_pkce_pair_hides_the_verifier() {
    let pkce = Pkce::from_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
    assert!(!format!("{pkce:?}").contains("dBjftJeZ4CVP"));
}
