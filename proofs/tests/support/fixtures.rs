pub const USER_ACP_POLICY: &str = r#"name: test-user-policy
description: A test policy for user document access control

resources:
  - name: users
    permissions:
      - name: read
        expr: writer + reader
      - name: share
        expr: writer + reader
      - name: decrypt
        expr: writer + reader
      - name: finalize
      - name: update
        expr: writer
      - name: delete
        expr: writer
    relations:
      - name: writer
        types:
          - actor
      - name: reader
        types:
          - actor"#;

pub const PRODUCT_SCHEMA: &str = "type Product { name: String  sku: String  price: Int }";

pub fn users_schema_with_policy(policy_id: &str) -> String {
    format!(
        r#"type User @policy(id: "{}", resource: "users") {{ name: String  age: Int }}"#,
        policy_id
    )
}
