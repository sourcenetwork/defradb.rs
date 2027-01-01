//! How far a lens's state reaches across the output documents it produces:
//! each module declares it through a `shared_state` export, and a pipeline's
//! net scope follows from its modules' declarations (#3647, "The lens:
//! declared"; modelled in `proofs/lean/ViewInputScope.lean`).

use crate::{Error, Result, TransformId};

/// How far one module's, or one pipeline's, state reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharedState {
    /// State spans every output document of the view: the view is refreshed
    /// in full. A module that declares nothing is `All`.
    All,
    /// State spans one query output and every output document it produces.
    Single,
    /// State spans the output documents that share a grouping ID, which the
    /// module's `group` export returns.
    Fn,
}

impl SharedState {
    /// The scope a `shared_state` export's return value names.
    pub fn from_declared(value: i32) -> Option<Self> {
        match value {
            0 => Some(Self::All),
            1 => Some(Self::Single),
            2 => Some(Self::Fn),
            _ => None,
        }
    }
}

/// What a module's `shared_state` export gave, before it is checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Declared {
    /// The module exports no `shared_state`.
    Absent,
    /// `shared_state` is a function `() -> i32` and returned this.
    Value(i32),
    /// `shared_state` is exported but is not a function `() -> i32`.
    NotAFunction,
}

/// What one module of a lens declares, read once from a fresh instance
/// before its `set_param`, so it cannot depend on its parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModuleScope {
    /// Its `shared_state` export.
    pub declared: Declared,
    /// Whether it exports a function named `group`.
    pub exports_group: bool,
}

impl ModuleScope {
    /// A module that declares nothing and exports no `group`: `All`.
    pub const UNDECLARED: Self = Self {
        declared: Declared::Absent,
        exports_group: false,
    };
}

/// A lens pipeline's net scope, and the modules that declare `Fn` in a mix
/// the net scope treats as `All`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineScope {
    /// The net scope.
    pub net: SharedState,
    /// The positions, counted from 0, of the `Fn` modules of a mix that makes
    /// the pipeline `All`; empty otherwise.
    pub fn_mix: Vec<usize>,
}

/// The pipeline's scope while it is folded: `None` is the empty pipeline,
/// which leaves the scope to the modules around it (`ViewInputScope.Net`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Net {
    None,
    Single,
    Fn,
    All,
}

impl From<SharedState> for Net {
    fn from(scope: SharedState) -> Self {
        match scope {
            SharedState::All => Self::All,
            SharedState::Single => Self::Single,
            SharedState::Fn => Self::Fn,
        }
    }
}

/// Pipeline `before`, then pipeline `after` (`ViewInputScope.seq`).
fn seq(before: Net, after: Net) -> Net {
    match (before, after) {
        (Net::None, x) | (x, Net::None) => x,
        (Net::All, _) | (_, Net::All) => Net::All,
        (Net::Single, Net::Single) => Net::Single,
        (Net::Fn, Net::Single) => Net::Fn,
        (Net::Single, Net::Fn) | (Net::Fn, Net::Fn) => Net::All,
    }
}

/// The net scope of `modules`, in pipeline order (`ViewInputScope.netScope`):
/// `Single` when every module is `Single`, `All` when any is `All`, `Fn` when
/// the first is `Fn` and every other `Single`, and `All` for any other mix
/// with `Fn`. A pipeline with no modules (a view with no lens) is `Single`.
pub fn net_shared_state(modules: &[SharedState]) -> SharedState {
    match modules
        .iter()
        .rev()
        .fold(Net::None, |rest, module| seq(Net::from(*module), rest))
    {
        Net::None | Net::Single => SharedState::Single,
        Net::Fn => SharedState::Fn,
        Net::All => SharedState::All,
    }
}

/// Checks each module's declaration of lens `transform` and works out the
/// pipeline's net scope. A module whose `shared_state` is not `0`, `1` or `2`,
/// or is not a function `() -> i32`, is refused, and so is a module that
/// declares `Fn` without exporting `group`, whatever the net scope.
pub fn pipeline_scope(transform: &TransformId, modules: &[ModuleScope]) -> Result<PipelineScope> {
    let mut scopes = Vec::with_capacity(modules.len());
    for (position, module) in modules.iter().enumerate() {
        let scope = match module.declared {
            Declared::Absent => SharedState::All,
            Declared::Value(value) => {
                SharedState::from_declared(value).ok_or_else(|| Error::InvalidSharedState {
                    position,
                    transform: transform.to_string(),
                    value: value.to_string(),
                })?
            }
            Declared::NotAFunction => {
                return Err(Error::InvalidSharedState {
                    position,
                    transform: transform.to_string(),
                    value: "not a function () -> i32".to_string(),
                })
            }
        };
        if scope == SharedState::Fn && !module.exports_group {
            return Err(Error::MissingGroup {
                position,
                transform: transform.to_string(),
            });
        }
        scopes.push(scope);
    }
    let net = net_shared_state(&scopes);
    let fn_mix = if net == SharedState::All && !scopes.contains(&SharedState::All) {
        positions_of(&scopes, SharedState::Fn)
    } else {
        Vec::new()
    };
    Ok(PipelineScope { net, fn_mix })
}

fn positions_of(scopes: &[SharedState], wanted: SharedState) -> Vec<usize> {
    scopes
        .iter()
        .enumerate()
        .filter_map(|(position, scope)| (*scope == wanted).then_some(position))
        .collect()
}

#[cfg(test)]
mod tests;
