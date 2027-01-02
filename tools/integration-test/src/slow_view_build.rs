//! A view build that takes seconds, for what happens while one runs: the
//! view reads its documents through a lens that spins on each of them.

use serde_json::json;

use crate::actions::shared::{Lens, LensModule};
use crate::actions::{Actions, AddLens, LensFile, Request};
use crate::scenario::{captures, Common, Text};

const LENS: &str = "slowViewLens";

/// How many documents [`add_documents`] creates.
const DOCS: usize = 1500;

/// How often the lens runs on each document.
const MODULES: usize = 20;

/// The turns of one run, under the fuel a lens gets for one document.
const SPINS: u64 = 120_000;

/// Writes the lens into `directory` and adds it on the node `common` names,
/// capturing its ID for [`transform`].
pub fn add_lens(directory: &std::path::Path, common: Common) -> [Actions; 2] {
    let path = directory.join("slow.wasm");
    [
        LensFile {
            path: path.to_string_lossy().into(),
            contents: Some(module(SPINS)),
            ..Default::default()
        }
        .into(),
        AddLens {
            lens: Lens {
                lenses: Some(vec![
                    LensModule {
                        arguments: json!(null),
                        path: format!("file://{}", path.display()),
                    };
                    MODULES
                ]),
            },
            common: Common {
                capture: captures([(LENS, "/lensID")]),
                ..common
            },
            ..Default::default()
        }
        .into(),
    ]
}

/// The `transformCID` of a view that runs the lens [`add_lens`] added.
pub fn transform() -> Option<Text> {
    Some(Text::reference(LENS))
}

/// Creates the documents of `collection`, whose `value` counts up from 0.
pub fn add_documents(collection: &str, common: Common) -> Actions {
    let docs: Vec<String> = (0..DOCS).map(|n| format!("{{value: {n}}}")).collect();
    Request {
        request: format!(
            "mutation {{ add_{collection}(input: [{}]) {{ value }} }}",
            docs.join(", ")
        )
        .into(),
        common,
        ..Default::default()
    }
    .into()
}

/// A lens that hands each document on after `spins` turns of an empty loop,
/// so a build through it takes a while.
fn module(spins: u64) -> Vec<u8> {
    wat::parse_str(format!(
        r#"
        (module
          (import "lens" "next" (func $next (result i32)))
          (memory (export "memory") 1)
          (func (export "alloc") (param i32) (result i32) i32.const 1024)
          (func (export "set_param") (param i32) (result i32) i32.const 0)
          (func (export "transform") (result i32)
            (local $left i64)
            i64.const {spins}
            local.set $left
            loop $spin
              local.get $left
              i64.const 1
              i64.sub
              local.tee $left
              i64.eqz
              i32.eqz
              br_if $spin
            end
            call $next))
        "#
    ))
    .unwrap()
}
