//! What a verified write brings so the node may act for its signer.

/// The bearer a verified write presents for its signer. A local document
/// ACP authorizes inside the write's transaction and reads none of this.
///
/// The credential is the signer's own and is used for the signer only.
#[derive(Clone, PartialEq, Eq)]
pub enum SignerCredential {
    /// Nothing.
    None,
    /// The signer's token, as a caller presents one over HTTP.
    Delegation(String),
}

impl SignerCredential {
    /// `context` carrying this credential for `signer` and for no one else.
    pub(crate) fn carried_by(
        self,
        context: defra_core::RequestContext,
        signer: &str,
    ) -> defra_core::RequestContext {
        match self {
            Self::None => context.with_bearer(Some(signer.to_owned()), None),
            Self::Delegation(token) => context.with_bearer(Some(signer.to_owned()), Some(token)),
        }
    }
}

impl std::fmt::Debug for SignerCredential {
    /// A delegation is a credential: its token is never printed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::None => "None",
            Self::Delegation(_) => "Delegation(..)",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIGNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
    const OTHER: &str = "did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR";

    fn carried(credential: SignerCredential) -> defra_core::RequestContext {
        credential.carried_by(defra_core::RequestContext::default(), SIGNER)
    }

    #[test]
    fn a_credential_is_carried_for_its_signer_only() {
        let plain = carried(SignerCredential::Delegation("plain".into()));
        assert_eq!(plain.bearer_token_for(SIGNER).as_deref(), Some("plain"));
        assert_eq!(plain.bearer_token_for(OTHER), None);
    }

    #[test]
    fn no_credential_reads_no_token_the_process_holds() {
        defra_core::signing::set_request_bearer_token(SIGNER, "stored");
        let none = carried(SignerCredential::None);
        assert_eq!(none.bearer_token_for(SIGNER), None);
        defra_core::signing::clear_request_bearer_token(SIGNER);
    }

    #[test]
    fn a_credential_is_not_printed() {
        let credential = SignerCredential::Delegation("secret".into());
        assert!(!format!("{credential:?}").contains("secret"));
    }
}
