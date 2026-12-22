use super::*;
use query::update_parts::Run;
use rapidhash::RapidHashSet;

impl Collection {
    /// Returns whether no field remains to write. Call only without explicit
    /// encryption and outside downsample sources, whose reassertions are samples.
    pub(crate) async fn retain_changed_fields(
        &self,
        datastore: &NamespaceView,
        doc_short_id: u64,
        doc: &mut Document,
        modified_fields: &mut RapidHashSet<String>,
        run: Run,
    ) -> Result<bool> {
        let dependencies = run.written(
            &self.crdts,
            self.schema(),
            self.write_indexes(),
            modified_fields,
            |field| doc.pending_op(field).is_some(),
        );
        // A set replacement stamps every element it names, so it writes even
        // when it names exactly what the set holds.
        let replaces_set = |field: &str| {
            self.schema()
                .fields
                .iter()
                .any(|f| f.name == field && f.crdt_type == schema::CType::Set)
        };
        let compared: RapidHashSet<String> = modified_fields
            .iter()
            .filter(|field| {
                doc.pending_op(field).is_none()
                    && dependencies.contains(*field)
                    && !replaces_set(field)
            })
            .cloned()
            .collect();
        if compared.is_empty() && !modified_fields.is_empty() {
            return Ok(false);
        }
        let version = self.load_version(datastore, doc_short_id).await?;
        if version.as_deref() != Some(self.version_id()) {
            return Ok(false);
        }
        let id = doc
            .id()
            .ok_or_else(|| Error::InvalidDocument("update requires a document ID".into()))?;
        let Some(mut committed) = self
            .get_with_datastore_fields_at(datastore, doc_short_id, id, &compared, version)
            .await?
        else {
            return Ok(false);
        };
        for field in &compared {
            if !super::value::same_register_field(doc, &committed, field) {
                continue;
            }
            modified_fields.remove(field);
            // No block needs the caller's spelling. Move the read value
            // into the result rather than projecting the array again.
            if !self
                .schema()
                .field_by_name(field)
                .is_some_and(super::value::is_float_register)
            {
                continue;
            }
            if let (Some(input), Some(stored)) = (doc.get_mut(field), committed.get_mut(field)) {
                std::mem::swap(input.value_mut(), stored.value_mut());
            } else {
                doc.remove(field);
            }
        }
        Ok(modified_fields.is_empty())
    }
}
