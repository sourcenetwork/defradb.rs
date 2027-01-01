use super::*;

use SharedState::{All, Fn, Single};

const ALL: [SharedState; 3] = [All, Single, Fn];

fn module(value: i32, exports_group: bool) -> ModuleScope {
    ModuleScope {
        declared: Declared::Value(value),
        exports_group,
    }
}

fn lens() -> TransformId {
    TransformId::new("bafylens")
}

/// Every pipeline of up to `len` modules.
fn pipelines(len: usize) -> Vec<Vec<SharedState>> {
    let mut all = vec![Vec::new()];
    let mut last = vec![Vec::new()];
    for _ in 0..len {
        last = last
            .iter()
            .flat_map(|prefix: &Vec<SharedState>| {
                ALL.iter().map(move |scope| {
                    let mut next = prefix.clone();
                    next.push(*scope);
                    next
                })
            })
            .collect();
        all.extend(last.iter().cloned());
    }
    all
}

/// The design's four-row table, written out row by row.
fn table(modules: &[SharedState]) -> SharedState {
    if modules.iter().all(|m| *m == Single) {
        Single
    } else if modules.contains(&All) {
        All
    } else if modules[0] == Fn && modules[1..].iter().all(|m| *m == Single) {
        Fn
    } else {
        All
    }
}

#[test]
fn net_follows_the_table_for_every_pipeline_up_to_four_modules() {
    for modules in pipelines(4) {
        assert_eq!(net_shared_state(&modules), table(&modules), "{modules:?}");
    }
}

#[test]
fn net_of_no_lens_is_single() {
    assert_eq!(net_shared_state(&[]), Single);
}

#[test]
fn order_matters() {
    assert_eq!(net_shared_state(&[Fn, Single]), Fn);
    assert_eq!(net_shared_state(&[Single, Fn]), All);
}

/// `net_append`: two pipelines run one after the other combine their net
/// scopes.
#[test]
fn net_of_a_concatenation_combines_the_parts() {
    let parts: Vec<_> = pipelines(2).into_iter().filter(|p| !p.is_empty()).collect();
    for p in &parts {
        for q in &parts {
            let joined: Vec<_> = p.iter().chain(q).copied().collect();
            assert_eq!(
                net_shared_state(&joined),
                net_shared_state(&[net_shared_state(p), net_shared_state(q)]),
                "{p:?} ++ {q:?}"
            );
        }
    }
}

#[test]
fn an_undeclared_module_is_all() {
    let scope = pipeline_scope(&lens(), &[ModuleScope::UNDECLARED, module(1, false)]).unwrap();
    assert_eq!(scope.net, All);
    assert!(scope.fn_mix.is_empty());
}

#[test]
fn a_first_fn_module_with_single_after_it_is_fn() {
    let scope = pipeline_scope(&lens(), &[module(2, true), module(1, false)]).unwrap();
    assert_eq!(
        scope,
        PipelineScope {
            net: Fn,
            fn_mix: Vec::new()
        }
    );
}

#[test]
fn an_fn_mix_names_its_fn_modules() {
    let scope = pipeline_scope(
        &lens(),
        &[module(1, false), module(2, true), module(2, true)],
    )
    .unwrap();
    assert_eq!(
        scope,
        PipelineScope {
            net: All,
            fn_mix: vec![1, 2]
        }
    );
}

#[test]
fn an_fn_module_beside_an_all_module_is_not_reported_as_a_mix() {
    let scope = pipeline_scope(&lens(), &[module(2, true), module(0, false)]).unwrap();
    assert_eq!(scope.net, All);
    assert!(scope.fn_mix.is_empty());
}

#[test]
fn an_unknown_value_is_refused_with_its_position() {
    let error = pipeline_scope(&lens(), &[module(1, false), module(7, false)]).unwrap_err();
    assert_eq!(
        error.to_string(),
        "invalid lens shared_state: module 1 of lens bafylens returned 7, expected 0 (All), 1 (Single) or 2 (Fn)"
    );
}

#[test]
fn an_export_that_is_not_a_function_is_refused() {
    let modules = [ModuleScope {
        declared: Declared::NotAFunction,
        exports_group: false,
    }];
    let error = pipeline_scope(&lens(), &modules).unwrap_err();
    assert_eq!(
        error.to_string(),
        "invalid lens shared_state: module 0 of lens bafylens returned not a function () -> i32, expected 0 (All), 1 (Single) or 2 (Fn)"
    );
}

#[test]
fn an_fn_module_without_group_is_refused_even_in_a_mix() {
    let error = pipeline_scope(&lens(), &[module(1, false), module(2, false)]).unwrap_err();
    assert_eq!(
        error.to_string(),
        "lens bafylens module 1 declares shared_state Fn but does not export group"
    );
}

#[test]
fn single_and_all_modules_need_no_group() {
    assert!(pipeline_scope(&lens(), &[module(0, false), module(1, false)]).is_ok());
}
