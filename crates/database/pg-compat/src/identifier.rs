use sqlparser::ast::Ident;

/// A SQL identifier as PostgreSQL resolves it: an unquoted identifier folds to
/// lower case, while a quoted identifier keeps the spelling between its quotes.
pub(crate) trait FoldedIdent {
    fn folded(&self) -> String;
}

impl FoldedIdent for Ident {
    fn folded(&self) -> String {
        if self.quote_style.is_some() {
            self.value.clone()
        } else {
            let folded = self.value.to_ascii_lowercase();
            if folded == "_docid" {
                "_docID".to_string()
            } else {
                folded
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::FoldedIdent;
    use sqlparser::ast::Ident;

    #[test]
    fn unquoted_identifiers_fold_and_quoted_ones_keep_their_spelling() {
        assert_eq!(Ident::new("DISCOUNT").folded(), "discount");
        assert_eq!(Ident::new("_DOCID").folded(), "_docID");
        assert_eq!(Ident::with_quote('"', "Discount").folded(), "Discount");
    }
}
