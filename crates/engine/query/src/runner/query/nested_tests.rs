use super::*;
use acp::{DocumentACP, DocumentPermission, Identity};
use async_trait::async_trait;
use bm25::{Document as Bm25Document, SearchEngineBuilder};
use document::Document;
use identity::Did;
use kovan::Atom;
use kovan_map::HopscotchMap;
use rapidhash::fast::RandomState;
use rapidhash::RapidHashMap;
use schema::{CollectionVersion, FieldDescription, FieldKind};

use super::super::nested_profile::ScopedFulltextProfile;
use crate::fetcher::FetchByIdsResult;
use crate::mapper::{Field, FullTextSearch, OrderBy, OrderCondition, OrderDirection};
use crate::planner::fulltext_page::RankedSearch;
use crate::planner::Planner;
use schema::PolicyDescription;

type ScoreKey = (String, String, String);

struct FullTextTestFetcher {
    docs: HopscotchMap<String, Arc<Atom<Vec<Document>>>, RandomState>,
    scores: HopscotchMap<ScoreKey, RapidHashMap<String, f64>, RandomState>,
    /// Refuse every BM25 index read, as the backstop refuses an undecided
    /// collection.
    refuse_scores: bool,
}

impl Default for FullTextTestFetcher {
    fn default() -> Self {
        Self {
            docs: HopscotchMap::with_hasher(RandomState::default()),
            scores: HopscotchMap::with_hasher(RandomState::default()),
            refuse_scores: false,
        }
    }
}

impl FullTextTestFetcher {
    fn add_doc(&self, collection: &str, doc: Document) {
        self.docs
            .get_or_insert(collection.to_string(), Arc::new(Atom::new(Vec::new())))
            .rcu(|docs| {
                let mut docs = docs.clone();
                docs.push(doc.clone());
                docs
            });
    }

    fn collection_docs(&self, collection: &str) -> Vec<Document> {
        self.docs
            .get(collection)
            .map(|docs| docs.load_clone())
            .unwrap_or_default()
    }

    fn set_scores(
        &self,
        collection: &str,
        field: &str,
        query: &str,
        scores: RapidHashMap<String, f64>,
    ) {
        self.scores.insert(
            (collection.to_string(), field.to_string(), query.to_string()),
            scores,
        );
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocFetcher for FullTextTestFetcher {
    /// A mock has no storage, so a document's short id is its 1-based position
    /// in the collection, mirroring how the real allocator hands them out.
    async fn stream_by_doc_short_ids(
        &self,
        collection_name: &str,
        doc_short_ids: &[u64],
        show_deleted: bool,
    ) -> Result<Box<dyn crate::doc_stream::DocStream>> {
        let all = self
            .get_all_with_deleted(collection_name, show_deleted)
            .await?;
        let picked = doc_short_ids
            .iter()
            .filter_map(|id| all.get(id.checked_sub(1)? as usize).cloned())
            .collect();
        Ok(Box::new(crate::doc_stream::VecStream::new(picked)))
    }
    async fn get_all(&self, collection_name: &str) -> Result<Vec<Document>> {
        Ok(self.collection_docs(collection_name))
    }

    /// In-memory mock: there is no storage to stream from.
    async fn stream_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> Result<Box<dyn crate::doc_stream::DocStream>> {
        Ok(Box::new(crate::doc_stream::VecStream::new(
            self.get_all_with_deleted(collection_name, show_deleted)
                .await?,
        )))
    }

    async fn get_by_ids(
        &self,
        collection_name: &str,
        doc_ids: &[String],
    ) -> Result<FetchByIdsResult> {
        let all = self.collection_docs(collection_name);

        let mut found = Vec::new();
        let mut missing = Vec::new();

        for id in doc_ids {
            let doc = all.iter().find(|d| {
                d.id()
                    .map(|doc_id| doc_id.to_string() == *id)
                    .unwrap_or(false)
            });
            match doc {
                Some(doc) => found.push(doc.clone()),
                None => missing.push(id.clone()),
            }
        }

        Ok(FetchByIdsResult::partial(found, missing))
    }

    async fn get_by_field_value(
        &self,
        collection_name: &str,
        field_name: &str,
        value: &str,
    ) -> Result<Vec<Document>> {
        let all = self.collection_docs(collection_name);

        Ok(all
            .into_iter()
            .filter(|doc| {
                doc.get(field_name)
                    .and_then(|v| v.as_str())
                    .map(|v| v == value)
                    .unwrap_or(false)
            })
            .collect())
    }

    async fn search_fulltext_scored_within(
        &self,
        collection_name: &str,
        field_name: &str,
        query: &str,
        _candidates: Option<&[u64]>,
    ) -> Result<RapidHashMap<String, f64>> {
        if self.refuse_scores {
            return Err(crate::error::QueryError::access_refused(
                "not authorized to perform operation. Permission: get-collection",
            ));
        }
        Ok(self
            .scores
            .get(&(
                collection_name.to_string(),
                field_name.to_string(),
                query.to_string(),
            ))
            .unwrap_or_default())
    }
}

fn relation_collections() -> (
    CollectionVersion,
    CollectionVersion,
    RapidHashMap<String, Arc<CollectionVersion>>,
) {
    let file_collection = CollectionVersion::new(
        "File",
        "v1",
        "coll-file",
        vec![
            FieldDescription::new(
                "1",
                "_docID",
                FieldKind::doc_id(),
                schema::CType::LwwRegister,
            ),
            FieldDescription::new("2", "name", FieldKind::string(), schema::CType::LwwRegister),
            FieldDescription::new("3", "path", FieldKind::string(), schema::CType::LwwRegister),
            FieldDescription::new(
                "4",
                "functions",
                FieldKind::relation("Function", true),
                schema::CType::LwwRegister,
            )
            .with_relation_name("file_functions"),
        ],
    );

    let function_collection = CollectionVersion::new(
        "Function",
        "v1",
        "coll-function",
        vec![
            FieldDescription::new(
                "1",
                "_docID",
                FieldKind::doc_id(),
                schema::CType::LwwRegister,
            ),
            FieldDescription::new("2", "name", FieldKind::string(), schema::CType::LwwRegister),
            FieldDescription::new(
                "3",
                "file",
                FieldKind::relation("File", false),
                schema::CType::LwwRegister,
            )
            .with_relation_name("file_functions")
            .as_primary(),
            FieldDescription::new(
                "4",
                "_fileID",
                FieldKind::doc_id(),
                schema::CType::LwwRegister,
            )
            .with_relation_name("file_functions")
            .as_primary(),
        ],
    );

    let file_collection = Arc::new(file_collection);
    let function_collection = Arc::new(function_collection);
    let collections_map = RapidHashMap::from_iter([
        (file_collection.name.clone(), file_collection.clone()),
        (
            function_collection.name.clone(),
            function_collection.clone(),
        ),
    ]);

    (
        (*file_collection).clone(),
        (*function_collection).clone(),
        collections_map,
    )
}

fn parsed_relation_collections() -> (
    CollectionVersion,
    CollectionVersion,
    RapidHashMap<String, Arc<CollectionVersion>>,
) {
    let collections = crate::parse_sdl(
        r#"
        type File {
            name: String @fulltext
            path: String @fulltext
            content: String @fulltext
            functions: [Function]
        }

        type Function {
            name: String @fulltext
            content: String @fulltext
            qualifiedName: String
            startLine: Int
            file: File @primary
        }
        "#,
    )
    .unwrap();

    let file_collection = collections
        .iter()
        .find(|c| c.name == "File")
        .unwrap()
        .clone();
    let function_collection = collections
        .iter()
        .find(|c| c.name == "Function")
        .unwrap()
        .clone();
    let file_collection = Arc::new(file_collection);
    let function_collection = Arc::new(function_collection);
    let collections_map = RapidHashMap::from_iter([
        (file_collection.name.clone(), file_collection.clone()),
        (
            function_collection.name.clone(),
            function_collection.clone(),
        ),
    ]);

    (
        (*file_collection).clone(),
        (*function_collection).clone(),
        collections_map,
    )
}

fn relation_collections_resolved_by_id() -> (
    CollectionVersion,
    CollectionVersion,
    RapidHashMap<String, Arc<CollectionVersion>>,
) {
    let file_collection = CollectionVersion::new(
        "File",
        "vers-file",
        "coll-file",
        vec![
            FieldDescription::new(
                "1",
                "_docID",
                FieldKind::doc_id(),
                schema::CType::LwwRegister,
            ),
            FieldDescription::new("2", "name", FieldKind::string(), schema::CType::LwwRegister),
        ],
    );

    let function_collection = CollectionVersion::new(
        "Function",
        "vers-function",
        "coll-function",
        vec![
            FieldDescription::new(
                "1",
                "_docID",
                FieldKind::doc_id(),
                schema::CType::LwwRegister,
            ),
            FieldDescription::new("2", "name", FieldKind::string(), schema::CType::LwwRegister),
            FieldDescription::new(
                "3",
                "file",
                FieldKind::relation("coll-file", false),
                schema::CType::LwwRegister,
            )
            .as_primary(),
            FieldDescription::new(
                "4",
                "_fileID",
                FieldKind::doc_id(),
                schema::CType::LwwRegister,
            )
            .as_primary(),
        ],
    );

    let file_collection = Arc::new(file_collection);
    let function_collection = Arc::new(function_collection);
    let collections_map = RapidHashMap::from_iter([
        (file_collection.name.clone(), file_collection.clone()),
        (
            function_collection.name.clone(),
            function_collection.clone(),
        ),
    ]);

    (
        (*file_collection).clone(),
        (*function_collection).clone(),
        collections_map,
    )
}

fn doc(json: &str) -> Document {
    crate::test_utils::doc_from_json(json)
}

struct MockDocumentAcp {
    private_docs: RapidHashMap<String, Did>,
    /// Every access check fails, as if the ACP provider were unreachable.
    fail_checks: bool,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocumentACP for MockDocumentAcp {
    async fn register_doc_object(
        &self,
        _identity: &Did,
        _policy_id: &str,
        _resource_name: &str,
        _doc_id: &str,
        _relationships: &[acp::DerivedRelationship],
    ) -> acp::Result<()> {
        Ok(())
    }

    async fn is_doc_registered(
        &self,
        _policy_id: &str,
        _resource_name: &str,
        doc_id: &str,
    ) -> acp::Result<bool> {
        Ok(self.private_docs.contains_key(doc_id))
    }

    async fn get_doc_owner(
        &self,
        _policy_id: &str,
        _resource_name: &str,
        doc_id: &str,
    ) -> acp::Result<Option<Did>> {
        Ok(self.private_docs.get(doc_id).cloned())
    }

    async fn check_doc_access(
        &self,
        identity: &Identity,
        _permission: DocumentPermission,
        _policy_id: &str,
        _resource_name: &str,
        doc_id: &str,
    ) -> acp::Result<bool> {
        if self.fail_checks {
            return Err(acp::Error::PolicyLookup("provider unreachable".into()));
        }
        Ok(match self.private_docs.get(doc_id) {
            None => true,
            Some(owner) => identity.did().map(|did| did == owner).unwrap_or(false),
        })
    }

    async fn add_actor_relationship(
        &self,
        _requestor: &Did,
        _target: &Did,
        _policy_id: &str,
        _collection_id: &str,
        _doc_id: &str,
        _relation: &str,
        _managing_relations: &[String],
    ) -> acp::Result<bool> {
        Ok(false)
    }

    async fn delete_actor_relationship(
        &self,
        _requestor: &Did,
        _target: &Did,
        _policy_id: &str,
        _collection_id: &str,
        _doc_id: &str,
        _relation: &str,
        _managing_relations: &[String],
    ) -> acp::Result<bool> {
        Ok(false)
    }

    async fn unregister_doc_object(
        &self,
        _policy_id: &str,
        _resource_name: &str,
        _doc_id: &str,
    ) -> acp::Result<()> {
        Ok(())
    }
}

#[test]
fn compute_fulltext_path_scores_lifts_parent_relation_scores() {
    workers::block_on(async {
        let (file_collection, function_collection, collections_map) = relation_collections();
        let fetcher = FullTextTestFetcher::default();
        let file_1 = "bae-7b649bba-3168-5c05-827c-514c0f8d56fd";
        let file_2 = "bae-47bd7c29-69cc-5b8a-856f-caaa93d9ace0";
        let fn_1 = "bae-bdeed30f-a5e4-5952-93df-27eccec5a5b9";
        let fn_2 = "bae-daad4cec-56aa-5b13-9502-657f29321b5d";

        fetcher.add_doc(
            "File",
            doc(&format!(
                r#"{{"_docID":"{file_1}","name":"auth.rs","path":"src/auth.rs"}}"#
            )),
        );
        fetcher.add_doc(
            "File",
            doc(&format!(
                r#"{{"_docID":"{file_2}","name":"utils.rs","path":"src/utils.rs"}}"#
            )),
        );
        fetcher.add_doc(
            "Function",
            doc(&format!(
                r#"{{"_docID":"{fn_1}","name":"handle_request","_fileID":"{file_1}"}}"#
            )),
        );
        fetcher.add_doc(
            "Function",
            doc(&format!(
                r#"{{"_docID":"{fn_2}","name":"handle_request","_fileID":"{file_2}"}}"#
            )),
        );
        fetcher.set_scores(
            "File",
            "name",
            "auth",
            RapidHashMap::from_iter([(file_1.to_string(), 1.5)]),
        );

        let runner = QueryRunner::new(fetcher, vec![file_collection, function_collection]);
        let scores = runner
            .compute_fulltext_path_scores(
                collections_map.get("Function").unwrap().clone(),
                "file.name",
                "auth",
                runner.fetcher.as_ref(),
                &collections_map,
                Default::default(),
            )
            .await
            .unwrap();

        assert_eq!(scores.get(fn_1), Some(&1.5));
        assert!(!scores.contains_key(fn_2));
    })
    .unwrap()
}

#[test]
fn nested_acp_relations_keep_public_join_targets() {
    workers::block_on(async {
    let employee_owner =
        Did::new("did:key:z6MktwupdmLXVVqTzCw4i46r4uGyosGXRnR3XjN4Zq7oMMsw").unwrap();

    let mut company_collection = CollectionVersion::new(
        "Company",
        "v1",
        "coll-company",
        vec![
            FieldDescription::new("1", "_docID", FieldKind::doc_id(), schema::CType::LwwRegister),
            FieldDescription::new("2", "name", FieldKind::string(), schema::CType::LwwRegister),
            FieldDescription::new("3", "employees", FieldKind::relation("Employee", true), schema::CType::LwwRegister)
                .with_relation_name("employee_company"),
        ],
    );
    company_collection.policy = Some(PolicyDescription::new("policy", "companies"));

    let mut employee_collection = CollectionVersion::new(
        "Employee",
        "v1",
        "coll-employee",
        vec![
            FieldDescription::new("1", "_docID", FieldKind::doc_id(), schema::CType::LwwRegister),
            FieldDescription::new("2", "name", FieldKind::string(), schema::CType::LwwRegister),
            FieldDescription::new("3", "company", FieldKind::relation("Company", false), schema::CType::LwwRegister)
                .with_relation_name("employee_company")
                .as_primary(),
            FieldDescription::new("4", "_companyID", FieldKind::doc_id(), schema::CType::LwwRegister)
                .with_relation_name("employee_company")
                .as_primary(),
        ],
    );
    employee_collection.policy = Some(PolicyDescription::new("policy", "employees"));

    let fetcher = crate::test_utils::MockFetcher::new();
    let company_public = "bae-7b649bba-3168-5c05-827c-514c0f8d56fd";
    let company_private = "bae-47bd7c29-69cc-5b8a-856f-caaa93d9ace0";
    let emp_public_public = "bae-bdeed30f-a5e4-5952-93df-27eccec5a5b9";
    let emp_public_private = "bae-daad4cec-56aa-5b13-9502-657f29321b5d";
    let emp_private_public = "bae-0c6127be-2c8f-5984-b5ca-a7f4343a5123";
    let emp_private_private = "bae-7aa1c1b0-7546-5b1d-81f8-6f9d972b8e38";

    fetcher.add_doc(
        "Company",
        doc(&format!(
            r#"{{"_docID":"{company_public}","name":"Public Company"}}"#
        )),
    );
    fetcher.add_doc(
        "Company",
        doc(&format!(
            r#"{{"_docID":"{company_private}","name":"Private Company"}}"#
        )),
    );
    fetcher.add_doc(
        "Employee",
        doc(&format!(
            r#"{{"_docID":"{emp_public_public}","name":"PubEmp in PubCompany","_companyID":"{company_public}"}}"#,
        )),
    );
    fetcher.add_doc(
        "Employee",
        doc(&format!(
            r#"{{"_docID":"{emp_public_private}","name":"PubEmp in PrivateCompany","_companyID":"{company_private}"}}"#,
        )),
    );
    fetcher.add_doc(
        "Employee",
        doc(&format!(
            r#"{{"_docID":"{emp_private_public}","name":"PrivateEmp in PubCompany","_companyID":"{company_public}"}}"#,
        )),
    );
    fetcher.add_doc(
        "Employee",
        doc(&format!(
            r#"{{"_docID":"{emp_private_private}","name":"PrivateEmp in PrivateCompany","_companyID":"{company_private}"}}"#,
        )),
    );

    let acp = Arc::new(MockDocumentAcp {
        private_docs: RapidHashMap::from_iter([
            (company_private.to_string(), employee_owner.clone()),
            (emp_private_public.to_string(), employee_owner.clone()),
            (emp_private_private.to_string(), employee_owner),
        ]),
        fail_checks: false,
    });

    let runner =
        QueryRunner::new(fetcher, vec![company_collection, employee_collection]).with_acp(acp);

    let result = runner
        .execute_query(
            r#"
            query {
                Employee {
                    name
                    company {
                        name
                    }
                }
            }
            "#,
        )
        .await
        .unwrap();

    let JsonValue::Object(obj) = result else {
        panic!("expected object result");
    };
    let JsonValue::Array(employees) = obj.get("Employee").cloned().unwrap() else {
        panic!("expected employee array");
    };

    assert_eq!(employees.len(), 2);

    let by_name: RapidHashMap<_, _> = employees
        .iter()
        .map(|employee| {
            (
                employee["name"].as_str().unwrap().to_string(),
                employee["company"].clone(),
            )
        })
        .collect();

    assert!(by_name["PubEmp in PrivateCompany"].is_null());
    assert_eq!(by_name["PubEmp in PubCompany"]["name"], "Public Company");
})
    .unwrap()
}

#[test]
fn compute_fulltext_path_scores_lifts_reverse_relation_scores() {
    workers::block_on(async {
        let (file_collection, function_collection, collections_map) = relation_collections();
        let fetcher = FullTextTestFetcher::default();
        let file_1 = "bae-7b649bba-3168-5c05-827c-514c0f8d56fd";
        let file_2 = "bae-47bd7c29-69cc-5b8a-856f-caaa93d9ace0";
        let fn_1 = "bae-bdeed30f-a5e4-5952-93df-27eccec5a5b9";
        let fn_2 = "bae-daad4cec-56aa-5b13-9502-657f29321b5d";

        fetcher.add_doc(
            "File",
            doc(&format!(
                r#"{{"_docID":"{file_1}","name":"auth.rs","path":"src/auth.rs"}}"#
            )),
        );
        fetcher.add_doc(
            "File",
            doc(&format!(
                r#"{{"_docID":"{file_2}","name":"utils.rs","path":"src/utils.rs"}}"#
            )),
        );
        fetcher.add_doc(
            "Function",
            doc(&format!(
                r#"{{"_docID":"{fn_1}","name":"parse_token","_fileID":"{file_1}"}}"#
            )),
        );
        fetcher.add_doc(
            "Function",
            doc(&format!(
                r#"{{"_docID":"{fn_2}","name":"format_output","_fileID":"{file_2}"}}"#
            )),
        );
        fetcher.set_scores(
            "Function",
            "name",
            "parse_token",
            RapidHashMap::from_iter([(fn_1.to_string(), 2.0)]),
        );

        let runner = QueryRunner::new(fetcher, vec![file_collection, function_collection]);
        let scores = runner
            .compute_fulltext_path_scores(
                collections_map.get("File").unwrap().clone(),
                "functions.name",
                "parse_token",
                runner.fetcher.as_ref(),
                &collections_map,
                Default::default(),
            )
            .await
            .unwrap();

        assert_eq!(scores.get(file_1), Some(&2.0));
        assert!(!scores.contains_key(file_2));
    })
    .unwrap()
}

#[test]
fn compute_fulltext_path_scores_with_parsed_sdl_schema() {
    workers::block_on(async {
    let (_file_collection, _function_collection, collections_map) = parsed_relation_collections();
    let function_collection = collections_map.get("Function").unwrap();
    let file_field = function_collection.field_by_name("file").unwrap();

    assert!(file_field.is_primary);
    assert!(!file_field.kind.is_array());
    assert_eq!(file_field.relation_name.as_deref(), Some("file_function"));

    let fetcher = FullTextTestFetcher::default();
    let file_1 = "bae-7b649bba-3168-5c05-827c-514c0f8d56fd";
    let file_2 = "bae-47bd7c29-69cc-5b8a-856f-caaa93d9ace0";
    let fn_1 = "bae-bdeed30f-a5e4-5952-93df-27eccec5a5b9";
    let fn_2 = "bae-daad4cec-56aa-5b13-9502-657f29321b5d";

    fetcher.add_doc(
        "Function",
        doc(&format!(
            r#"{{"_docID":"{fn_1}","name":"handle_request","content":"handles inbound requests","_fileID":"{file_1}"}}"#
        )),
    );
    fetcher.add_doc(
        "Function",
        doc(&format!(
            r#"{{"_docID":"{fn_2}","name":"handle_request","content":"handles inbound requests","_fileID":"{file_2}"}}"#
        )),
    );
    fetcher.set_scores(
        "File",
        "content",
        "auth",
        RapidHashMap::from_iter([(file_1.to_string(), 0.7)]),
    );

    let runner = QueryRunner::new(fetcher, vec![]);
    let scores = runner
        .compute_fulltext_path_scores(
            function_collection.clone(),
            "file.content",
            "auth",
            runner.fetcher.as_ref(),
            &collections_map,
                Default::default(),
        )
        .await
        .unwrap();

    assert_eq!(scores.get(fn_1), Some(&0.7));
    assert!(!scores.contains_key(fn_2));
})
    .unwrap()
}

#[test]
fn compute_fulltext_path_scores_resolves_target_collection_by_collection_id() {
    workers::block_on(async {
        let (file_collection, function_collection, collections_map) =
            relation_collections_resolved_by_id();
        let fetcher = FullTextTestFetcher::default();
        let file_1 = "bae-7b649bba-3168-5c05-827c-514c0f8d56fd";
        let fn_1 = "bae-bdeed30f-a5e4-5952-93df-27eccec5a5b9";

        fetcher.add_doc(
            "Function",
            doc(&format!(
                r#"{{"_docID":"{fn_1}","name":"handle_request","_fileID":"{file_1}"}}"#
            )),
        );
        fetcher.set_scores(
            "File",
            "name",
            "auth",
            RapidHashMap::from_iter([(file_1.to_string(), 1.25)]),
        );

        let runner = QueryRunner::new(fetcher, vec![file_collection, function_collection]);
        let scores = runner
            .compute_fulltext_path_scores(
                collections_map.get("Function").unwrap().clone(),
                "file.name",
                "auth",
                runner.fetcher.as_ref(),
                &collections_map,
                Default::default(),
            )
            .await
            .unwrap();

        assert_eq!(scores.get(fn_1), Some(&1.25));
    })
    .unwrap()
}

/// A backstop refusal from the BM25 precompute is the request's: the batch
/// fails as the walk's refusal would, instead of the field going missing with
/// the write left to commit.
#[test]
fn a_refused_bm25_precompute_fails_the_request() {
    workers::block_on(async {
        let (_file_collection, _function_collection, collections_map) =
            parsed_relation_collections();
        let fetcher = FullTextTestFetcher {
            refuse_scores: true,
            ..Default::default()
        };
        let select = crate::parse_query(
            r#"query {
            File {
                score: BM25(query: "auth", fields: ["name"])
            }
        }"#,
        )
        .unwrap()
        .into_iter()
        .next()
        .unwrap();

        let runner = QueryRunner::new(fetcher, vec![]);
        let error = runner
            .precompute_fulltext_scores(&select, runner.fetcher.as_ref(), &collections_map, None, None)
            .await
            .expect_err("the precompute's refusal is the request's");
        assert!(
            matches!(&error, crate::error::QueryError::AccessRefused(message) if message.ends_with("get-collection")),
            "{error}"
        );
    })
    .unwrap()
}

#[test]
fn precompute_fulltext_scores_scopes_nested_bm25_aliases() {
    workers::block_on(async {
    let (_file_collection, _function_collection, collections_map) = parsed_relation_collections();
    let fetcher = FullTextTestFetcher::default();
    let file_1 = "bae-7b649bba-3168-5c05-827c-514c0f8d56fd";
    let fn_1 = "bae-bdeed30f-a5e4-5952-93df-27eccec5a5b9";

    fetcher.add_doc(
        "Function",
        doc(&format!(
            r#"{{"_docID":"{fn_1}","name":"handle_request","content":"handles inbound requests","_fileID":"{file_1}"}}"#
        )),
    );
    fetcher.set_scores(
        "File",
        "name",
        "auth",
        RapidHashMap::from_iter([(file_1.to_string(), 1.0)]),
    );

    let select = crate::parse_query(
        r#"query {
            File {
                score: BM25(query: "auth", fields: ["name"])
                functions {
                    score: BM25(query: "auth", fields: ["file.name"])
                }
            }
        }"#,
    )
    .unwrap()
    .into_iter()
    .next()
    .unwrap();

    let runner = QueryRunner::new(fetcher, vec![]);
    let scores = runner
        .precompute_fulltext_scores(&select, runner.fetcher.as_ref(), &collections_map, None, None)
        .await
        .unwrap();

    let root_scope = vec![select.field.output_name().to_string()];
    let child_scope = vec![
        select.field.output_name().to_string(),
        "functions".to_string(),
    ];
    let root_key = Planner::fts_score_key(&root_scope, "score");
    let child_key = Planner::fts_score_key(&child_scope, "score");

    assert_ne!(root_key, child_key);
    assert_eq!(
        scores.get(&root_key).and_then(|m| m.get(file_1)),
        Some(&1.0)
    );
    assert_eq!(scores.get(&child_key).and_then(|m| m.get(fn_1)), Some(&1.0));
})
    .unwrap()
}

#[test]
fn precompute_fulltext_scores_skips_nested_local_bm25_fields() {
    workers::block_on(async {
        let (_file_collection, _function_collection, collections_map) =
            parsed_relation_collections();
        let fetcher = FullTextTestFetcher::default();
        let fn_1 = "bae-bdeed30f-a5e4-5952-93df-27eccec5a5b9";

        fetcher.set_scores(
            "Function",
            "name",
            "handle",
            RapidHashMap::from_iter([(fn_1.to_string(), 1.75)]),
        );

        let select = crate::parse_query(
            r#"query {
            File {
                functions(order: {_alias: {score: DESC}}) {
                    score: BM25(query: "handle", fields: ["name"])
                }
            }
        }"#,
        )
        .unwrap()
        .into_iter()
        .next()
        .unwrap();

        let runner = QueryRunner::new(fetcher, vec![]);
        let scores = runner
            .precompute_fulltext_scores(
                &select,
                runner.fetcher.as_ref(),
                &collections_map,
                None,
                None,
            )
            .await
            .unwrap();

        let child_scope = vec![
            select.field.output_name().to_string(),
            "functions".to_string(),
        ];
        let child_key = Planner::fts_score_key(&child_scope, "score");

        assert!(!scores.contains_key(&child_key));
    })
    .unwrap()
}

#[test]
fn apply_scoped_relation_fulltext_scores_and_orders_nested_items() {
    let select = crate::parse_query(
        r#"query {
            Session {
                messages(order: {_alias: {score: DESC}}) {
                    _docID
                    score: BM25(query: "rust", fields: ["content"])
                }
            }
        }"#,
    )
    .unwrap()
    .into_iter()
    .next()
    .unwrap();

    let results = vec![serde_json::json!({
        "_docID": "session-1",
        "messages": [
            {"_docID": "msg-1", "content": "rust search"},
            {"_docID": "msg-2", "content": "rust rust rust rust rust"},
            {"_docID": "msg-3", "content": "database tuning"}
        ]
    })];

    let scored = QueryRunner::apply_scoped_relation_fulltext(results, &select);
    let messages = scored[0]["messages"].as_array().unwrap();

    assert_eq!(messages[0]["_docID"], "msg-2");
    assert_eq!(messages[2]["_docID"], "msg-3");
    assert!(messages[0]["score"].as_f64().unwrap() > messages[1]["score"].as_f64().unwrap());
    assert_eq!(messages[2]["score"].as_f64(), Some(0.0));
}

#[test]
fn compute_scoped_fulltext_scores_matches_bm25_crate_scores() {
    let select = crate::parse_query(
        r#"query {
            Session {
                messages {
                    _docID
                    score: BM25(query: "cargo cargo bm25", fields: ["content"])
                }
            }
        }"#,
    )
    .unwrap()
    .into_iter()
    .next()
    .unwrap();

    let items = vec![
        serde_json::json!({
            "_docID": "msg-1",
            "content": "cargo test keeps bm25 search relevant for rust queries"
        }),
        serde_json::json!({
            "_docID": "msg-2",
            "content": "cargo cargo fmt and cargo bench help benchmark bm25 tuning"
        }),
        serde_json::json!({
            "_docID": "msg-3",
            "content": "graph joins and filters dominate this query path"
        }),
    ];

    let nested_select = select
        .fields
        .iter()
        .find_map(|requestable| match requestable {
            Requestable::Select(nested_select) => Some(nested_select),
            _ => None,
        })
        .expect("messages selection should be present");
    let fts = nested_select
        .fields
        .iter()
        .find_map(|requestable| match requestable {
            Requestable::FullTextSearch(fts) => Some(fts),
            _ => None,
        })
        .expect("BM25 selection should be present");

    let mut profile = ScopedFulltextProfile::default();
    let scoped_scores =
        QueryRunner::compute_scoped_fulltext_scores(&items, fts, &mut profile, None);

    let documents = items
        .iter()
        .map(|item| {
            Bm25Document::new(
                item["_docID"].as_str().unwrap().to_string(),
                item["content"].as_str().unwrap().to_string(),
            )
        })
        .collect::<Vec<_>>();
    #[cfg(not(target_arch = "wasm32"))]
    let tokenizer = storage::index::FullTextTokenizer::default();
    #[cfg(target_arch = "wasm32")]
    let tokenizer = storage::index::english_fulltext::EnglishTokenizer::default();
    let engine =
        SearchEngineBuilder::<String, u32, _>::with_tokenizer_and_documents(tokenizer, documents)
            .build();
    let expected_scores = engine
        .search("cargo cargo bm25", None)
        .into_iter()
        .map(|result| (result.document.id, result.score as f64))
        .collect::<RapidHashMap<_, _>>();

    assert_eq!(scoped_scores.len(), items.len());
    for (doc_id, expected_score) in expected_scores {
        let item_index = items
            .iter()
            .position(|item| item["_docID"].as_str() == Some(doc_id.as_str()))
            .unwrap_or_else(|| panic!("missing item for {doc_id}"));
        let actual_score = scoped_scores[item_index];
        assert!(
            (actual_score - expected_score).abs() < 1e-6,
            "score mismatch for {doc_id}: expected {expected_score}, got {actual_score}"
        );
    }

    let zero_score_index = items
        .iter()
        .position(|item| item["_docID"].as_str() == Some("msg-3"))
        .unwrap();
    assert_eq!(scoped_scores[zero_score_index], 0.0);
}

#[test]
fn apply_scoped_relation_fulltext_top_k_preserves_offset_window() {
    let select = crate::parse_query(
        r#"query {
            Session {
                messages(limit: 1, offset: 1, order: {_alias: {score: DESC}}) {
                    _docID
                    score: BM25(query: "rust", fields: ["content"])
                }
            }
        }"#,
    )
    .unwrap()
    .into_iter()
    .next()
    .unwrap();

    let results = vec![serde_json::json!({
        "_docID": "session-1",
        "messages": [
            {"_docID": "msg-1", "content": "rust search"},
            {"_docID": "msg-2", "content": "rust rust rust rust rust"},
            {"_docID": "msg-3", "content": "database tuning"},
            {"_docID": "msg-4", "content": "distributed systems"}
        ]
    })];

    let scored = QueryRunner::apply_scoped_relation_fulltext(results, &select);
    let prelimited_messages = scored[0]["messages"].as_array().unwrap();

    assert_eq!(prelimited_messages.len(), 2);
    assert_eq!(prelimited_messages[0]["_docID"], "msg-2");
    assert_eq!(prelimited_messages[1]["_docID"], "msg-1");

    let limited = QueryRunner::apply_relation_limits(scored, &select);
    let messages = limited[0]["messages"].as_array().unwrap();

    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["_docID"], "msg-1");
}

#[test]
fn apply_scoped_relation_fulltext_top_k_preserves_original_zero_score_order() {
    let select = crate::parse_query(
        r#"query {
            Session {
                messages(limit: 2, order: {_alias: {score: DESC}}) {
                    _docID
                    score: BM25(query: "missing", fields: ["content"])
                }
            }
        }"#,
    )
    .unwrap()
    .into_iter()
    .next()
    .unwrap();

    let results = vec![serde_json::json!({
        "_docID": "session-1",
        "messages": [
            {"_docID": "msg-1", "content": "rust search"},
            {"_docID": "msg-2", "content": "rust rust rust rust rust"},
            {"_docID": "msg-3", "content": "database tuning"}
        ]
    })];

    let scored = QueryRunner::apply_scoped_relation_fulltext(results, &select);
    let messages = scored[0]["messages"].as_array().unwrap();

    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["_docID"], "msg-1");
    assert_eq!(messages[1]["_docID"], "msg-2");
    assert_eq!(messages[0]["score"].as_f64(), Some(0.0));
    assert_eq!(messages[1]["score"].as_f64(), Some(0.0));
}

/// `File`s whose `Function`s are under a policy, with one function matching
/// "handle" for the `File { BM25(fields: ["functions.name"]) }` search.
fn path_under_a_policy() -> (
    FullTextTestFetcher,
    Vec<CollectionVersion>,
    RapidHashMap<String, Arc<CollectionVersion>>,
    crate::mapper::Select,
    &'static str,
) {
    let (file_collection, mut function_collection, _) = relation_collections();
    function_collection.policy = Some(PolicyDescription::new("policy", "functions"));
    let collections = vec![file_collection, function_collection];
    let collections_map = collections
        .iter()
        .map(|collection| (collection.name.clone(), Arc::new(collection.clone())))
        .collect();

    let file = "bae-7b649bba-3168-5c05-827c-514c0f8d56fd";
    let function = "bae-bdeed30f-a5e4-5952-93df-27eccec5a5b9";
    let fetcher = FullTextTestFetcher::default();
    fetcher.add_doc(
        "File",
        doc(&format!(r#"{{"_docID":"{file}","name":"auth.rs"}}"#)),
    );
    fetcher.add_doc(
        "Function",
        doc(&format!(
            r#"{{"_docID":"{function}","name":"handle","_fileID":"{file}"}}"#
        )),
    );
    fetcher.set_scores(
        "Function",
        "name",
        "handle",
        RapidHashMap::from_iter([(function.to_string(), 1.0)]),
    );
    let select = crate::parse_query(
        r#"query { File { score: BM25(query: "handle", fields: ["functions.name"]) } }"#,
    )
    .unwrap()
    .into_iter()
    .next()
    .unwrap();
    (fetcher, collections, collections_map, select, file)
}

#[test]
fn a_strict_search_fails_when_an_access_check_on_its_path_cannot_be_answered() {
    workers::block_on(async {
        let (fetcher, collections, collections_map, select, _) = path_under_a_policy();
        let runner = QueryRunner::new(fetcher, collections)
            .with_acp(Arc::new(MockDocumentAcp {
                private_docs: RapidHashMap::default(),
                fail_checks: true,
            }))
            .for_request(defra_core::RequestContext::ambient().with_strict_access_reads());
        let error = runner
            .precompute_fulltext_scores(
                &select,
                runner.fetcher.as_ref(),
                &collections_map,
                None,
                None,
            )
            .await
            .expect_err("a check that cannot be answered fails a strict read");
        assert!(
            matches!(
                error,
                crate::error::QueryError::AccessCheckUnavailable { .. }
            ),
            "{error}"
        );
    })
    .unwrap()
}

#[test]
fn a_search_leaves_out_a_document_whose_access_check_cannot_be_answered() {
    workers::block_on(async {
        let (fetcher, collections, collections_map, select, file) = path_under_a_policy();
        let runner = QueryRunner::new(fetcher, collections).with_acp(Arc::new(MockDocumentAcp {
            private_docs: RapidHashMap::default(),
            fail_checks: true,
        }));
        let scores = runner
            .precompute_fulltext_scores(
                &select,
                runner.fetcher.as_ref(),
                &collections_map,
                None,
                None,
            )
            .await
            .unwrap();
        // The unanswerable check hides the function, so the file it points at
        // is not scored from it.
        assert!(
            scores.values().all(|path| !path.contains_key(file)),
            "{scores:?}"
        );
    })
    .unwrap()
}

/// Hides every `Function` from the reader, or none.
struct FunctionReads {
    allow: bool,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl crate::access_hooks::ReadValidator for FunctionReads {
    fn governs(&self, collection: &CollectionVersion) -> bool {
        collection.name == "Function"
    }

    async fn may_read(
        &self,
        _request: &crate::access_hooks::ReadRequest<'_>,
    ) -> crate::Result<bool> {
        Ok(self.allow)
    }
}

#[test]
fn an_app_read_check_decides_which_documents_of_a_path_score() {
    workers::block_on(async {
        for allow in [true, false] {
            let (fetcher, collections, collections_map, select, file) = path_under_a_policy();
            let runner = QueryRunner::new(fetcher, collections)
                .with_acp(Arc::new(MockDocumentAcp {
                    private_docs: RapidHashMap::default(),
                    fail_checks: false,
                }))
                .with_read_validator(Arc::new(FunctionReads { allow }));
            let scores = runner
                .precompute_fulltext_scores(
                    &select,
                    runner.fetcher.as_ref(),
                    &collections_map,
                    None,
                    None,
                )
                .await
                .unwrap();
            let scored = scores.values().any(|path| path.contains_key(file));
            assert_eq!(scored, allow, "{scores:?}");
        }
    })
    .unwrap()
}

#[test]
fn only_an_authenticated_bypass_reader_is_spared_the_access_check() {
    workers::block_on(async {
        let reader = Did::new("did:key:z6MktwupdmLXVVqTzCw4i46r4uGyosGXRnR3XjN4Zq7oMMsw").unwrap();
        for (identity, spared) in [(Some(&reader), true), (None, false)] {
            let (fetcher, collections, collections_map, select, file) = path_under_a_policy();
            let runner = QueryRunner::new(fetcher, collections)
                .with_acp(Arc::new(MockDocumentAcp {
                    private_docs: RapidHashMap::default(),
                    fail_checks: true,
                }))
                .for_request(
                    defra_core::RequestContext::ambient()
                        .with_strict_access_reads()
                        .with_dac_bypass(true),
                );
            let result = runner
                .precompute_fulltext_scores(
                    &select,
                    runner.fetcher.as_ref(),
                    &collections_map,
                    identity,
                    None,
                )
                .await;
            match (spared, result) {
                (true, Ok(scores)) => {
                    assert!(
                        scores.values().any(|path| path.contains_key(file)),
                        "{scores:?}"
                    )
                }
                (false, Err(crate::error::QueryError::AccessCheckUnavailable { .. })) => {}
                (_, other) => panic!("unexpected {other:?}"),
            }
        }
    })
    .unwrap()
}

/// An app read validator that fails on a path's document. `AppReadCheck`
/// treats a failing validator as a refusal ("Read validator failed, hiding
/// document"), for a plan's permission filter and for a path search alike.
struct FailingFunctionReads;

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl crate::access_hooks::ReadValidator for FailingFunctionReads {
    fn governs(&self, collection: &CollectionVersion) -> bool {
        collection.name == "Function"
    }

    async fn may_read(
        &self,
        _request: &crate::access_hooks::ReadRequest<'_>,
    ) -> crate::Result<bool> {
        Err(crate::error::QueryError::execution("validator unreachable"))
    }
}

#[test]
fn a_failing_app_validator_hides_the_path_document_as_it_hides_a_read() {
    workers::block_on(async {
        let (fetcher, collections, collections_map, select, file) = path_under_a_policy();
        let runner = QueryRunner::new(fetcher, collections)
            .with_acp(Arc::new(MockDocumentAcp {
                private_docs: RapidHashMap::default(),
                fail_checks: false,
            }))
            .with_read_validator(Arc::new(FailingFunctionReads));
        let scores = runner
            .precompute_fulltext_scores(
                &select,
                runner.fetcher.as_ref(),
                &collections_map,
                None,
                None,
            )
            .await
            .unwrap();
        assert!(
            !scores.values().any(|path| path.contains_key(file)),
            "{scores:?}"
        );
    })
    .unwrap()
}

/// A relation or a stored field under the score's own name leaves two values an
/// order by that name could mean, so no search ranks the page.
#[test]
fn a_score_that_shares_its_name_ranks_no_page() {
    let (_, function, _) = parsed_relation_collections();
    let ranks = |select: Select| RankedSearch::of(&select, &function).is_some();
    let scored = |name: &str| {
        Select::new("Function")
            .with_fulltext_search(
                FullTextSearch::new(vec!["content".to_string()], "apple").with_alias(name),
            )
            .with_order(
                OrderBy::new().with_condition(OrderCondition::new(name, OrderDirection::Desc)),
            )
            .with_limit(2)
    };
    let page = || scored("score");
    let named = |alias: &str| {
        let mut file = Select::new("File");
        file.field = Field::with_alias("file", alias);
        page().with_select(file)
    };
    assert!(ranks(page()));
    assert!(ranks(named("book")));
    assert!(!ranks(named("score")));
    assert!(!ranks(scored("content")));
}
