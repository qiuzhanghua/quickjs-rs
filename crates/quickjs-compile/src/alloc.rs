//! Fallible allocation helpers for the compiler's source-sized tables.
//!
//! The compiler's instruction, constant, atom, local and scope tables all grow with the
//! source text. A raw `Vec::push` calls `handle_alloc_error` when the allocator refuses,
//! which aborts the host; every such growth in the compiler goes through one of these
//! helpers instead, so a refusal is reported as [`ParseFail::OutOfMemory`] and the engine
//! can turn it into the catchable `InternalError: out of memory`.

pub(crate) use js_parse::TryClone;
use js_parse::{PResult, ParseFail};

/// Push onto a vector, reserving fallibly when it is full.
#[inline(never)]
pub(crate) fn try_push<T>(vec: &mut Vec<T>, value: T) -> PResult<()> {
    if vec.len() == vec.capacity() {
        let grow = vec.capacity().max(16);
        vec.try_reserve(grow).map_err(|_| ParseFail::OutOfMemory)?;
    }
    vec.push(value);
    Ok(())
}

/// Push onto a vector with room for `extra` more elements reserved up front.
#[inline(never)]
pub(crate) fn try_extend<T>(vec: &mut Vec<T>, extra: usize) -> PResult<()> {
    if vec.capacity() - vec.len() < extra {
        vec.try_reserve(extra.max(vec.capacity()).max(16))
            .map_err(|_| ParseFail::OutOfMemory)?;
    }
    Ok(())
}

/// A `Vec` with room for `capacity` elements, reserved fallibly.
#[inline(never)]
pub(crate) fn try_vec_with_capacity<T>(capacity: usize) -> PResult<Vec<T>> {
    let mut out: Vec<T> = Vec::new();
    out.try_reserve_exact(capacity)
        .map_err(|_| ParseFail::OutOfMemory)?;
    Ok(out)
}

/// A vector of `len` copies of `value`, allocated fallibly.
#[inline(never)]
pub(crate) fn try_vec_filled<T: Clone>(value: T, len: usize) -> PResult<Vec<T>> {
    let mut out: Vec<T> = try_vec_with_capacity(len)?;
    for _ in 0..len {
        out.push(value.clone());
    }
    Ok(out)
}

/// Copy a slice of fallibly cloneable values into a fresh vector.
#[inline(never)]
pub(crate) fn try_clone_slice<T: TryClone>(items: &[T]) -> PResult<Vec<T>> {
    let mut out: Vec<T> = try_vec_with_capacity(items.len())?;
    for item in items {
        out.push(item.try_clone()?);
    }
    Ok(out)
}

/// A vector built from a fixed array of items, reserved fallibly.
#[inline(never)]
pub(crate) fn try_vec_from<T, const N: usize>(items: [T; N]) -> PResult<Vec<T>> {
    let mut out: Vec<T> = try_vec_with_capacity(N)?;
    for item in items {
        out.push(item);
    }
    Ok(out)
}

/// A hash map with room for `capacity` entries, reserved fallibly.
#[inline(never)]
pub(crate) fn try_map_with_capacity<K: Eq + std::hash::Hash, V>(
    capacity: usize,
) -> PResult<std::collections::HashMap<K, V>> {
    let mut out = std::collections::HashMap::new();
    out.try_reserve(capacity)
        .map_err(|_| ParseFail::OutOfMemory)?;
    Ok(out)
}

/// `vec![…]` whose growth is fallible; usable only from a function returning [`PResult`].
macro_rules! tvec {
    () => { Vec::new() };
    ($elem:expr; $n:expr) => { crate::alloc::try_vec_filled($elem, $n)? };
    ($($x:expr),+ $(,)?) => { crate::alloc::try_vec_from([$($x),+])? };
}
pub(crate) use tvec;

/// [`Atom::from_text`](crate::bytecode::Atom::from_text) with a fallible string copy.
#[inline(never)]
pub(crate) fn try_atom_from_text(text: &str) -> PResult<crate::bytecode::Atom> {
    match crate::bytecode::canonical_array_index(text) {
        Some(index) => Ok(crate::bytecode::Atom::Index(index)),
        None => Ok(crate::bytecode::Atom::Str(try_wtf8_new(text)?)),
    }
}

/// [`Atom::from_wtf8`](crate::bytecode::Atom::from_wtf8) with a fallible copy.
#[inline(never)]
pub(crate) fn try_atom_from_wtf8(text: &js_parse::Wtf8) -> PResult<crate::bytecode::Atom> {
    match text.as_str() {
        Some(plain) => try_atom_from_text(plain),
        None => Ok(crate::bytecode::Atom::Str(try_wtf8(text)?)),
    }
}

/// An owned `Wtf8` for `text`, allocated fallibly.
#[inline(never)]
fn try_wtf8_new(text: &str) -> PResult<js_parse::Wtf8> {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::new();
    out.try_reserve_exact(bytes.len())
        .map_err(|_| ParseFail::OutOfMemory)?;
    out.extend_from_slice(bytes);
    Ok(js_parse::Wtf8::from_parts(out, true))
}

/// Insert into a vector at `index`, reserving fallibly when it is full.
#[inline(never)]
pub(crate) fn try_insert<T>(vec: &mut Vec<T>, index: usize, value: T) -> PResult<()> {
    if vec.len() == vec.capacity() {
        let grow = vec.capacity().max(16);
        vec.try_reserve(grow).map_err(|_| ParseFail::OutOfMemory)?;
    }
    vec.insert(index, value);
    Ok(())
}

/// Append a slice to a vector, reserving fallibly when it is full.
#[inline(never)]
pub(crate) fn try_extend_slice<T: Clone>(vec: &mut Vec<T>, items: &[T]) -> PResult<()> {
    try_extend(vec, items.len())?;
    vec.extend_from_slice(items);
    Ok(())
}

/// Insert into a hash map, reserving fallibly when it is full.
#[inline(never)]
pub(crate) fn try_map_insert<K: Eq + std::hash::Hash, V>(
    map: &mut std::collections::HashMap<K, V>,
    key: K,
    value: V,
) -> PResult<()> {
    if map.capacity() - map.len() < 1 && !map.contains_key(&key) {
        let grow = map.capacity().max(16);
        map.try_reserve(grow).map_err(|_| ParseFail::OutOfMemory)?;
    }
    map.insert(key, value);
    Ok(())
}

/// Insert into a hash set, reserving fallibly when it is full.
#[inline(never)]
pub(crate) fn try_set_insert<T: Eq + std::hash::Hash>(
    set: &mut std::collections::HashSet<T>,
    value: T,
) -> PResult<bool> {
    if set.capacity() - set.len() < 1 && !set.contains(&value) {
        let grow = set.capacity().max(16);
        set.try_reserve(grow).map_err(|_| ParseFail::OutOfMemory)?;
    }
    Ok(set.insert(value))
}

/// A copy of `text` as an owned `String`, allocated fallibly.
#[inline(never)]
pub(crate) fn try_string(text: &str) -> PResult<String> {
    let mut out = String::new();
    out.try_reserve_exact(text.len())
        .map_err(|_| ParseFail::OutOfMemory)?;
    out.push_str(text);
    Ok(out)
}

/// Append a `&str` to a `String`, reserving fallibly when it is full.
#[inline(never)]
pub(crate) fn try_push_str(out: &mut String, text: &str) -> PResult<()> {
    if out.capacity() - out.len() < text.len() {
        let grow = text.len().max(out.capacity()).max(16);
        out.try_reserve(grow).map_err(|_| ParseFail::OutOfMemory)?;
    }
    out.push_str(text);
    Ok(())
}

/// Copy a slice into a fresh vector, allocated fallibly.
#[inline(never)]
pub(crate) fn try_copy_slice<T: Clone>(items: &[T]) -> PResult<Vec<T>> {
    let mut out: Vec<T> = try_vec_with_capacity(items.len())?;
    out.extend_from_slice(items);
    Ok(out)
}

/// Collect an iterator of fallible items into a vector, growing fallibly.
///
/// `collect::<PResult<Vec<_>>>()` would use `Result`'s `FromIterator`, which reserves the
/// whole lower size hint up front with a raw `Vec::with_capacity` — an abort window on a
/// length the source controls. This walks the iterator and grows through [`try_push`].
#[inline(never)]
pub(crate) fn try_collect_result<T, I: IntoIterator<Item = PResult<T>>>(
    items: I,
) -> PResult<Vec<T>> {
    let mut out: Vec<T> = Vec::new();
    for item in items {
        try_push(&mut out, item?)?;
    }
    Ok(out)
}

/// A `fmt::Write` sink whose growth is fallible; see the parser's identical sink.
struct FallibleSink {
    out: String,
    failed: bool,
}

impl std::fmt::Write for FallibleSink {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        if self.failed {
            return Ok(());
        }
        if try_push_str(&mut self.out, text).is_err() {
            self.failed = true;
        }
        Ok(())
    }
}

/// `format!(…)` whose result allocation is fallible.
#[inline(never)]
pub(crate) fn try_format(args: std::fmt::Arguments<'_>) -> PResult<String> {
    use std::fmt::Write as _;
    let mut sink = FallibleSink {
        out: String::new(),
        failed: false,
    };
    let _ = sink.write_fmt(args);
    if sink.failed {
        return Err(ParseFail::OutOfMemory);
    }
    Ok(sink.out)
}

/// Copy a `Wtf8` through a fallible byte copy.
#[inline(never)]
pub(crate) fn try_wtf8(value: &js_parse::Wtf8) -> PResult<js_parse::Wtf8> {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::new();
    out.try_reserve_exact(bytes.len())
        .map_err(|_| ParseFail::OutOfMemory)?;
    out.extend_from_slice(bytes);
    Ok(js_parse::Wtf8::from_parts(out, value.is_valid()))
}

/// Copy a `&str` into an owned `String`, fallibly.
#[inline(never)]
pub(crate) fn try_clone(text: &str) -> PResult<String> {
    try_string(text)
}

impl TryClone for crate::opcode::Opcode {
    fn try_clone(&self) -> PResult<crate::opcode::Opcode> {
        Ok(*self)
    }
}

impl TryClone for crate::bytecode::LineCol {
    fn try_clone(&self) -> PResult<crate::bytecode::LineCol> {
        Ok(*self)
    }
}

impl TryClone for crate::bytecode::Atom {
    fn try_clone(&self) -> PResult<crate::bytecode::Atom> {
        Ok(match self {
            crate::bytecode::Atom::Str(text) => crate::bytecode::Atom::Str(try_wtf8(text)?),
            crate::bytecode::Atom::Index(index) => crate::bytecode::Atom::Index(*index),
            crate::bytecode::Atom::Null => crate::bytecode::Atom::Null,
        })
    }
}

impl TryClone for crate::bytecode::VarDef {
    fn try_clone(&self) -> PResult<crate::bytecode::VarDef> {
        Ok(crate::bytecode::VarDef {
            name: try_string(&self.name)?,
            is_const: self.is_const,
            is_lexical: self.is_lexical,
            kind: self.kind,
            is_captured: self.is_captured,
            scope_level: self.scope_level,
            scope_next: self.scope_next,
        })
    }
}

impl TryClone for crate::bytecode::ClosureVar {
    fn try_clone(&self) -> PResult<crate::bytecode::ClosureVar> {
        Ok(crate::bytecode::ClosureVar {
            name: try_string(&self.name)?,
            is_const: self.is_const,
            is_lexical: self.is_lexical,
            is_function_decl: self.is_function_decl,
            closure_type: self.closure_type,
            var_idx: self.var_idx,
        })
    }
}

impl TryClone for crate::bytecode::Constant {
    fn try_clone(&self) -> PResult<crate::bytecode::Constant> {
        use crate::bytecode::Constant;
        Ok(match self {
            Constant::Number(value) => Constant::Number(*value),
            Constant::String(text) => Constant::String(try_wtf8(text)?),
            Constant::BigInt { digits, radix } => Constant::BigInt {
                digits: try_string(digits)?,
                radix: *radix,
            },
            // The `Box<Function>` is a fixed-size cell per compiled function, not a
            // source-length table: it stays a raw `Box::new` and is recorded as a C12
            // boundary. The `Function`'s own vectors and strings are all fallible.
            Constant::Function(function) => Constant::Function(Box::new((**function).try_clone()?)),
            Constant::Template { site, cooked, raw } => Constant::Template {
                site: *site,
                cooked: cooked.try_clone()?,
                raw: raw.try_clone()?,
            },
        })
    }
}

impl TryClone for crate::bytecode::ModuleRequest {
    fn try_clone(&self) -> PResult<crate::bytecode::ModuleRequest> {
        Ok(crate::bytecode::ModuleRequest {
            specifier: try_string(&self.specifier)?,
            attributes: self.attributes.try_clone()?,
            phase: self.phase,
        })
    }
}

impl TryClone for crate::bytecode::ImportEntry {
    fn try_clone(&self) -> PResult<crate::bytecode::ImportEntry> {
        Ok(crate::bytecode::ImportEntry {
            module: self.module,
            name: try_string(&self.name)?,
            var_idx: self.var_idx,
            is_star: self.is_star,
            phase: self.phase,
        })
    }
}

impl TryClone for crate::bytecode::ExportEntry {
    fn try_clone(&self) -> PResult<crate::bytecode::ExportEntry> {
        use crate::bytecode::ExportEntry;
        Ok(match self {
            ExportEntry::Local {
                export_name,
                var_idx,
            } => ExportEntry::Local {
                export_name: try_string(export_name)?,
                var_idx: *var_idx,
            },
            ExportEntry::Indirect {
                export_name,
                module,
                import_name,
            } => ExportEntry::Indirect {
                export_name: try_string(export_name)?,
                module: *module,
                import_name: try_string(import_name)?,
            },
            ExportEntry::Star { module } => ExportEntry::Star { module: *module },
            ExportEntry::StarAs {
                export_name,
                module,
            } => ExportEntry::StarAs {
                export_name: try_string(export_name)?,
                module: *module,
            },
        })
    }
}

impl TryClone for crate::bytecode::EvalPrivate {
    fn try_clone(&self) -> PResult<crate::bytecode::EvalPrivate> {
        Ok(crate::bytecode::EvalPrivate {
            name: try_string(&self.name)?,
            kind: self.kind,
            setter: self.setter.try_clone()?,
        })
    }
}

impl TryClone for crate::bytecode::EvalVisible {
    fn try_clone(&self) -> PResult<crate::bytecode::EvalVisible> {
        Ok(crate::bytecode::EvalVisible {
            name: try_string(&self.name)?,
            is_arg: self.is_arg,
            index: self.index,
            owner: self.owner,
            captured: self.captured,
            read_only: self.read_only,
        })
    }
}

impl TryClone for crate::bytecode::EvalSite {
    fn try_clone(&self) -> PResult<crate::bytecode::EvalSite> {
        Ok(crate::bytecode::EvalSite {
            line: self.line,
            column: self.column,
            end_line: self.end_line,
            end_column: self.end_column,
            bindings: self.bindings.try_clone()?,
            private_names: self.private_names.try_clone()?,
            arguments_allowed: self.arguments_allowed,
        })
    }
}

impl TryClone for crate::bytecode::ModuleMeta {
    fn try_clone(&self) -> PResult<crate::bytecode::ModuleMeta> {
        Ok(crate::bytecode::ModuleMeta {
            requests: self.requests.try_clone()?,
            imports: self.imports.try_clone()?,
            exports: self.exports.try_clone()?,
        })
    }
}

impl TryClone for crate::bytecode::Function {
    fn try_clone(&self) -> PResult<crate::bytecode::Function> {
        Ok(crate::bytecode::Function {
            name: try_string(&self.name)?,
            args: self.args.try_clone()?,
            vars: self.vars.try_clone()?,
            closure_vars: self.closure_vars.try_clone()?,
            cpool: self.cpool.try_clone()?,
            atoms: self.atoms.try_clone()?,
            code: self.code.try_clone()?,
            positions: self.positions.try_clone()?,
            source: self.source.try_clone()?,
            filename: self.filename.try_clone()?,
            eval_sites: self.eval_sites.try_clone()?,
            module: match &self.module {
                Some(meta) => Some(Box::new((**meta).try_clone()?)),
                None => None,
            },
            kind: self.kind,
            strict: self.strict,
            is_derived_constructor: self.is_derived_constructor,
            is_script_body: self.is_script_body,
            is_arrow: self.is_arrow,
            new_target_allowed: self.new_target_allowed,
            super_allowed: self.super_allowed,
            super_call_allowed: self.super_call_allowed,
            has_parameter_expressions: self.has_parameter_expressions,
            simple_parameter_list: self.simple_parameter_list,
            body_start: self.body_start,
            defined_args: self.defined_args,
            stack_size: self.stack_size,
            var_ref_count: self.var_ref_count,
            line: self.line,
            column: self.column,
        })
    }
}
