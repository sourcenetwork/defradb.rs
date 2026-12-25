//! Conservative, bounded evidence that a module fits a private two-stack pool.

use wasmparser::{ExternalKind, FuncType, Operator, Parser, Payload, TypeRef, ValType};

const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_FUNCTIONS: usize = 16_384;
const MAX_WORK: usize = 65_536;

enum Target {
    Direct(u32),
    Indirect(u32),
}

/// Only a validated numeric core module can earn the optimization. An absent
/// proof is a fallback, never a registration error.
pub(super) fn eligible(bytes: &[u8], table_limit: u64) -> bool {
    analyze(bytes, table_limit).unwrap_or(false)
}

fn analyze(bytes: &[u8], table_limit: u64) -> Option<bool> {
    if bytes.len() > MAX_BYTES {
        return None;
    }
    let mut types = Vec::new();
    let mut functions = Vec::new();
    let mut bodies = Vec::new();
    let mut imports = 0;
    let mut allocator = None;
    let mut memories = 0;
    let mut tables = 0;
    let mut growth_fits = true;
    let mut grows_table = false;
    let mut budget = MAX_WORK;
    for payload in Parser::new(0).parse_all(bytes) {
        match payload.ok()? {
            Payload::TypeSection(reader) => {
                for ty in reader.into_iter_err_on_gc_types() {
                    let ty = ty.ok()?;
                    if types.len() == MAX_FUNCTIONS
                        || ty.params().len() > 16
                        || ty.results().len() > 4
                        || !ty.params().iter().chain(ty.results()).all(numeric)
                    {
                        return None;
                    }
                    types.push(ty);
                }
            }
            Payload::ImportSection(reader) => {
                for import in reader.into_imports() {
                    if functions.len() == MAX_FUNCTIONS {
                        return None;
                    }
                    let import = import.ok()?;
                    if import.module != "lens" || import.name != "next" {
                        return None;
                    }
                    let (TypeRef::Func(ty) | TypeRef::FuncExact(ty)) = import.ty else {
                        return None;
                    };
                    functions.push(ty);
                    imports += 1;
                }
            }
            Payload::FunctionSection(reader) => {
                for ty in reader {
                    if functions.len() == MAX_FUNCTIONS {
                        return None;
                    }
                    functions.push(ty.ok()?);
                }
            }
            Payload::MemorySection(reader) => {
                for memory in reader {
                    let memory = memory.ok()?;
                    memories += 1;
                    if memories > 1 || memory.memory64 || memory.shared {
                        return None;
                    }
                }
            }
            Payload::TableSection(reader) => {
                for table in reader {
                    let table = table.ok()?.ty;
                    tables += 1;
                    if tables > 1 || table.table64 || table.shared || table.initial > table_limit {
                        return None;
                    }
                    growth_fits &= table.maximum.is_some_and(|max| max <= table_limit);
                }
            }
            Payload::ExportSection(reader) => {
                for export in reader {
                    let export = export.ok()?;
                    if export.name == "alloc" && export.kind == ExternalKind::Func {
                        allocator = Some(export.index);
                    }
                }
            }
            Payload::StartSection { .. } => return None,
            Payload::CodeSectionEntry(body) => {
                let mut calls = Vec::new();
                let mut operators = body.get_operators_reader().ok()?;
                while !operators.eof() {
                    budget = budget.checked_sub(1)?;
                    match operators.read().ok()? {
                        Operator::Call { function_index }
                        | Operator::ReturnCall { function_index } => {
                            calls.push(Target::Direct(function_index))
                        }
                        Operator::CallIndirect { type_index, .. }
                        | Operator::ReturnCallIndirect { type_index, .. }
                        | Operator::CallRef { type_index }
                        | Operator::ReturnCallRef { type_index } => {
                            calls.push(Target::Indirect(type_index))
                        }
                        Operator::TableGrow { .. } => grows_table = true,
                        Operator::ContNew { .. }
                        | Operator::ContBind { .. }
                        | Operator::Suspend { .. }
                        | Operator::Resume { .. }
                        | Operator::ResumeThrow { .. }
                        | Operator::ResumeThrowRef { .. }
                        | Operator::Switch { .. } => return None,
                        _ => {}
                    }
                }
                bodies.push(calls);
            }
            _ => {}
        }
    }
    if grows_table && !growth_fits {
        return None;
    }
    local_allocator(allocator?, imports, &types, &functions, &bodies)
}

fn numeric(ty: &ValType) -> bool {
    matches!(
        ty,
        ValType::I32 | ValType::I64 | ValType::F32 | ValType::F64 | ValType::V128
    )
}

fn local_allocator(
    allocator: u32,
    imports: usize,
    types: &[FuncType],
    functions: &[u32],
    bodies: &[Vec<Target>],
) -> Option<bool> {
    let mut visited = vec![false; functions.len()];
    let mut work = vec![allocator];
    let mut budget = MAX_WORK;
    while let Some(function) = work.pop() {
        budget = budget.checked_sub(1)?;
        let function = function as usize;
        if function < imports {
            return Some(false);
        }
        if *visited.get(function)? {
            continue;
        }
        visited[function] = true;
        for target in bodies.get(function - imports)? {
            budget = budget.checked_sub(1)?;
            match *target {
                Target::Direct(index) => work.push(index),
                Target::Indirect(index) => {
                    let expected = types.get(index as usize)?;
                    // Numeric signatures have no reference subtyping. Include every
                    // matching function, even if today's table doesn't contain it.
                    for (index, ty) in functions.iter().enumerate() {
                        budget = budget.checked_sub(1)?;
                        if types.get(*ty as usize)? == expected {
                            work.push(u32::try_from(index).ok()?);
                        }
                    }
                }
            }
        }
    }
    Some(true)
}
