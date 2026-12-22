//! Serialisation of compiled bytecode.
//!
//! The format is our own — it deliberately does not interoperate with the C
//! implementation's binary blobs — but it keeps the same *semantics*: a compiled
//! function can be written out and read back without the source, which is what
//! `qjsc` relies on for ahead-of-time compilation.
//!
//! Layout, all integers big-endian:
//!
//! ```text
//! magic    4 bytes  "QJSB"
//! version  u16      format version
//! function          one function record, recursively
//!
//! function record:
//!   name        string (u32 length + UTF-8 bytes)
//!   kind        u8
//!   flags       u8    bit 0 = strict, bit 1 = arrow
//!   line, column u32 each
//!   defined_args u32  arity that counts towards `.length`
//!   args        u32 count, then name/flags records
//!   vars        u32 count, then name/flags/scope records
//!   closures    u32 count, then name/flags/type/index records
//!   cpool       u32 count, then constants
//!   code        u32 length + bytes
//!   stack_size  u32
//!   var_refs    u32
//!   positions   u32 count, then pc/line/column u32 each
//!   filename    optional string (tag u8: 0 none, 1 + string)
//!   source      optional string, present only when the writer kept it
//!   module      u8 tag: 0 = a script, 1 = module tables follow
//!                 requests  u32 count, then specifier + attribute pairs
//!                 imports   u32 count, then module/var_idx/name/is_star
//!                 exports   u32 count, then a tagged entry
//! ```
//!
//! The last three are not bytecode. They are what the *host* needs in order to run the
//! bytecode without the source: the file name a stack frame prints and a module records,
//! the source text `Function.prototype.toString` reports (dropped unless the writer asks,
//! which is what `qjsc`'s `--keep-source` is for), and the module tables — data the host
//! wires imports up from before the body runs.
//!
//! A version bump is required for any change to this layout; [`MAGIC`] plus
//! [`VERSION`] make a stale blob fail loudly instead of being misinterpreted.

use crate::bytecode::{
    Atom, ClosureType, ClosureVar, Constant, ExportEntry, Function, FunctionKind, ImportEntry,
    LineCol, ModuleMeta, ModuleRequest, VarDef, VarKind,
};
use js_parse::Wtf8;
use std::fmt;

/// File magic.
pub const MAGIC: [u8; 4] = *b"QJSB";

/// Format version. Bumped whenever the layout below changes — and *only* then.
///
/// A product built by `qjsc` links the **published** `quickjs-pure` unless it is given a
/// path, so the reader on the other side of this format can be an older release. Bumping
/// for a change the old reader could still decode makes every such product refuse to load.
/// (Widening a text field from UTF-8 to WTF-8 is that kind of change: the framing is
/// unchanged, and only a blob whose literal holds an unpaired surrogate can be rejected by
/// an old reader.)
///
/// 9 added the file name, the optional source text and the module tables. A blob written
/// by 8 still *loads* its bytecode correctly, but it cannot say which file it came from
/// or what it imports, so it is rejected rather than half-run.
///
/// 12 added the three lexical capability bits (`new.target` / `super.x` / `super()`),
/// which a direct `eval` inherits from its call site. They are a *separate* byte rather
/// than spare bits in the flags byte; that byte was already full, and an 11 reader would
/// otherwise read the capability byte as the line number's first byte and misparse the
/// whole function.
pub const VERSION: u16 = 13;

/// Why a blob could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DecodeError {
    /// The magic number is wrong; this is not our bytecode.
    BadMagic,
    /// The format version is not one this build understands.
    BadVersion(u16),
    /// The blob ends in the middle of a value.
    Truncated,
    /// A discriminant is out of range.
    BadTag(&'static str, u8),
    /// An atom entry has an unknown kind tag.
    BadAtomTag(u8),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::BadMagic => f.write_str("not QuickJS-RS bytecode (bad magic)"),
            DecodeError::BadVersion(v) => write!(f, "unsupported bytecode version {v}"),
            DecodeError::Truncated => f.write_str("truncated bytecode"),
            DecodeError::BadTag(what, tag) => write!(f, "invalid {what} tag {tag}"),
            DecodeError::BadAtomTag(tag) => write!(f, "invalid atom kind tag {tag}"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// What to keep besides the bytecode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Options {
    /// Keep the source text, which is what `Function.prototype.toString` and a stack
    /// trace's `file:line` context read from. Off by default: `qjsc` strips it unless
    /// asked (`--keep-source`), and a stripped blob is both smaller and not a copy of the
    /// original program.
    pub keep_source: bool,
}

/// Write a compiled function, including its nested functions, without its source text.
pub fn serialize(function: &Function) -> Vec<u8> {
    serialize_with(function, Options::default())
}

/// [`serialize`], with control over what is kept.
pub fn serialize_with(function: &Function, options: Options) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&VERSION.to_be_bytes());
    write_function(&mut out, function, options);
    out
}

/// Read a compiled function back.
pub fn deserialize(bytes: &[u8]) -> Result<Function, DecodeError> {
    let mut reader = Reader { bytes, pos: 0 };
    if reader.take(4)? != MAGIC {
        return Err(DecodeError::BadMagic);
    }
    let version = u16::from_be_bytes(reader.array::<2>()?);
    if version != VERSION {
        return Err(DecodeError::BadVersion(version));
    }
    read_function(&mut reader)
}

/// One atom, tagged by kind so a canonical array index survives the round trip as
/// a number rather than turning back into its decimal spelling.
fn write_atom(out: &mut Vec<u8>, atom: &Atom) {
    match atom {
        Atom::Str(text) => {
            out.push(0);
            write_wtf8(out, text);
        }
        Atom::Index(index) => {
            out.push(1);
            out.extend_from_slice(&index.to_be_bytes());
        }
        Atom::Null => out.push(2),
    }
}

fn read_atom(reader: &mut Reader<'_>) -> Result<Atom, DecodeError> {
    match reader.u8()? {
        0 => Ok(Atom::Str(reader.wtf8()?)),
        1 => Ok(Atom::Index(u32::from_be_bytes(reader.array::<4>()?))),
        2 => Ok(Atom::Null),
        tag => Err(DecodeError::BadAtomTag(tag)),
    }
}

fn write_string(out: &mut Vec<u8>, text: &str) {
    out.extend_from_slice(&(text.len() as u32).to_be_bytes());
    out.extend_from_slice(text.as_bytes());
}

/// A string that may hold an unpaired surrogate, which [`write_string`] already writes
/// byte-for-byte: WTF-8 is a self-synchronising encoding, so the length prefix is all the
/// framing it needs.
fn write_wtf8(out: &mut Vec<u8>, text: &Wtf8) {
    out.extend_from_slice(&(text.as_bytes().len() as u32).to_be_bytes());
    out.extend_from_slice(text.as_bytes());
}

fn write_var(out: &mut Vec<u8>, var: &VarDef) {
    write_string(out, &var.name);
    let mut flags = 0u8;
    if var.is_const {
        flags |= 1;
    }
    if var.is_lexical {
        flags |= 2;
    }
    if var.is_captured {
        flags |= 4;
    }
    out.push(flags);
    out.push(var_kind_tag(var.kind));
    out.extend_from_slice(&var.scope_level.to_be_bytes());
    match var.scope_next {
        Some(next) => {
            out.push(1);
            out.extend_from_slice(&next.to_be_bytes());
        }
        None => out.push(0),
    }
}

fn write_function(out: &mut Vec<u8>, function: &Function, options: Options) {
    write_string(out, &function.name);
    out.push(kind_tag(function.kind));
    out.push(
        u8::from(function.strict)
            | (u8::from(function.is_arrow) << 1)
            | (u8::from(function.has_parameter_expressions) << 2)
            | (u8::from(function.simple_parameter_list) << 3)
            | (u8::from(function.is_derived_constructor) << 4)
            | (u8::from(function.is_script_body) << 5),
    );
    // The three lexical capabilities, in a byte of their own: the flags byte above is
    // full, and these are a different question from the ones it carries.
    out.push(
        u8::from(function.new_target_allowed)
            | (u8::from(function.super_allowed) << 1)
            | (u8::from(function.super_call_allowed) << 2),
    );
    out.extend_from_slice(&function.line.to_be_bytes());
    out.extend_from_slice(&function.column.to_be_bytes());
    out.extend_from_slice(&function.body_start.0.to_be_bytes());
    out.extend_from_slice(&function.body_start.1.to_be_bytes());

    out.extend_from_slice(&function.defined_args.to_be_bytes());
    out.extend_from_slice(&(function.args.len() as u32).to_be_bytes());
    for arg in &function.args {
        write_var(out, arg);
    }
    out.extend_from_slice(&(function.vars.len() as u32).to_be_bytes());
    for var in &function.vars {
        write_var(out, var);
    }

    out.extend_from_slice(&(function.closure_vars.len() as u32).to_be_bytes());
    for closure in &function.closure_vars {
        write_string(out, &closure.name);
        let mut flags = 0u8;
        if closure.is_const {
            flags |= 1;
        }
        if closure.is_lexical {
            flags |= 2;
        }
        if closure.is_function_decl {
            flags |= 4;
        }
        out.push(flags);
        out.push(closure_type_tag(closure.closure_type));
        out.extend_from_slice(&closure.var_idx.to_be_bytes());
    }

    out.extend_from_slice(&(function.atoms.len() as u32).to_be_bytes());
    for atom in &function.atoms {
        write_atom(out, atom);
    }

    out.extend_from_slice(&(function.cpool.len() as u32).to_be_bytes());
    for constant in &function.cpool {
        write_constant(out, constant, options);
    }

    out.extend_from_slice(&(function.code.len() as u32).to_be_bytes());
    out.extend_from_slice(&function.code);
    out.extend_from_slice(&function.stack_size.to_be_bytes());
    out.extend_from_slice(&function.var_ref_count.to_be_bytes());
    // The eval-site table travels with the code for the same reason as the position
    // table: it is what lets a direct `eval` resolve a shadowed name to the right slot,
    // and it cannot be recomputed from the bytecode.
    out.extend_from_slice(&(function.eval_sites.len() as u32).to_be_bytes());
    for site in &function.eval_sites {
        out.extend_from_slice(&site.line.to_be_bytes());
        out.extend_from_slice(&site.column.to_be_bytes());
        out.extend_from_slice(&site.end_line.to_be_bytes());
        out.extend_from_slice(&site.end_column.to_be_bytes());
        out.extend_from_slice(&(site.bindings.len() as u32).to_be_bytes());
        for binding in &site.bindings {
            write_string(out, &binding.name);
            out.push(u8::from(binding.is_arg));
            out.extend_from_slice(&binding.index.to_be_bytes());
            out.extend_from_slice(&binding.owner.to_be_bytes());
            out.push(u8::from(binding.captured));
            out.push(binding.read_only);
        }
        // Whether the call site has an `arguments` binding; see `EvalSite`.
        out.push(u8::from(site.arguments_allowed));
        // The private names a class body around the call site declares, so an AOT product
        // runs `eval("this.#x")` the same way the interpreter does.
        out.extend_from_slice(&(site.private_names.len() as u32).to_be_bytes());
        for private in &site.private_names {
            write_string(out, &private.name);
            out.push(match private.kind {
                crate::bytecode::EvalPrivateKind::Field => 0,
                crate::bytecode::EvalPrivateKind::Method => 1,
                crate::bytecode::EvalPrivateKind::Getter => 2,
                crate::bytecode::EvalPrivateKind::Setter => 3,
            });
            match &private.setter {
                Some(setter) => {
                    out.push(1);
                    write_string(out, setter);
                }
                None => out.push(0),
            }
        }
    }

    // The position table travels with the code: an AOT binary that dropped it would
    // lose `error.stack`'s file:line:col even though the bytecode is identical.
    out.extend_from_slice(&(function.positions.len() as u32).to_be_bytes());
    for entry in &function.positions {
        out.extend_from_slice(&entry.pc.to_be_bytes());
        out.extend_from_slice(&entry.line.to_be_bytes());
        out.extend_from_slice(&entry.column.to_be_bytes());
    }

    // The file name a frame prints. The parser never sees it, so it cannot be recovered
    // from the bytecode: it is the host's to supply, and an AOT binary that dropped it
    // would report every frame as `<input>`.
    write_optional_string(out, function.filename.as_deref());
    // The source text, only when the writer kept it.
    write_optional_string(
        out,
        if options.keep_source {
            function.source.as_deref()
        } else {
            None
        },
    );
    write_module_meta(out, function.module.as_deref());
}

fn write_optional_string(out: &mut Vec<u8>, text: Option<&str>) {
    match text {
        Some(text) => {
            out.push(1);
            write_string(out, text);
        }
        None => out.push(0),
    }
}

/// The module tables, which are data rather than instructions: the host needs them in
/// order to wire the body's import cells to their exporters before the body runs.
fn write_module_meta(out: &mut Vec<u8>, meta: Option<&ModuleMeta>) {
    let Some(meta) = meta else {
        out.push(0);
        return;
    };
    out.push(1);
    out.extend_from_slice(&(meta.requests.len() as u32).to_be_bytes());
    for request in &meta.requests {
        write_string(out, &request.specifier);
        out.extend_from_slice(&(request.attributes.len() as u32).to_be_bytes());
        for (key, value) in &request.attributes {
            write_string(out, key);
            write_string(out, value);
        }
        out.push(phase_tag(request.phase));
    }
    out.extend_from_slice(&(meta.imports.len() as u32).to_be_bytes());
    for import in &meta.imports {
        out.extend_from_slice(&import.module.to_be_bytes());
        write_string(out, &import.name);
        out.extend_from_slice(&import.var_idx.to_be_bytes());
        out.push(u8::from(import.is_star));
        out.push(phase_tag(import.phase));
    }
    out.extend_from_slice(&(meta.exports.len() as u32).to_be_bytes());
    for export in &meta.exports {
        match export {
            ExportEntry::Local {
                export_name,
                var_idx,
            } => {
                out.push(0);
                write_string(out, export_name);
                out.extend_from_slice(&var_idx.to_be_bytes());
            }
            ExportEntry::Indirect {
                export_name,
                module,
                import_name,
            } => {
                out.push(1);
                write_string(out, export_name);
                out.extend_from_slice(&module.to_be_bytes());
                write_string(out, import_name);
            }
            ExportEntry::Star { module } => {
                out.push(2);
                out.extend_from_slice(&module.to_be_bytes());
            }
            ExportEntry::StarAs {
                export_name,
                module,
            } => {
                out.push(3);
                write_string(out, export_name);
                out.extend_from_slice(&module.to_be_bytes());
            }
        }
    }
}

fn write_constant(out: &mut Vec<u8>, constant: &Constant, options: Options) {
    match constant {
        Constant::Number(value) => {
            out.push(0);
            out.extend_from_slice(&value.to_bits().to_be_bytes());
        }
        Constant::String(text) => {
            out.push(1);
            write_wtf8(out, text);
        }
        Constant::BigInt { digits, radix } => {
            out.push(2);
            write_string(out, digits);
            out.push(*radix as u8);
        }
        Constant::Function(function) => {
            out.push(3);
            write_function(out, function, options);
        }
        Constant::Template { site, cooked, raw } => {
            out.push(4);
            out.extend_from_slice(&site.to_be_bytes());
            out.extend_from_slice(&(cooked.len() as u32).to_be_bytes());
            for quasi in cooked {
                match quasi {
                    Some(text) => {
                        out.push(1);
                        write_wtf8(out, text);
                    }
                    None => out.push(0),
                }
            }
            out.extend_from_slice(&(raw.len() as u32).to_be_bytes());
            for text in raw {
                write_string(out, text);
            }
        }
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], DecodeError> {
        let end = self.pos.checked_add(count).ok_or(DecodeError::Truncated)?;
        if end > self.bytes.len() {
            return Err(DecodeError::Truncated);
        }
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let slice = self.take(N)?;
        let mut out = [0u8; N];
        out.copy_from_slice(slice);
        Ok(out)
    }

    fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.array::<1>()?[0])
    }

    fn u16(&mut self) -> Result<u16, DecodeError> {
        Ok(u16::from_be_bytes(self.array::<2>()?))
    }

    fn u32(&mut self) -> Result<u32, DecodeError> {
        Ok(u32::from_be_bytes(self.array::<4>()?))
    }

    fn i32(&mut self) -> Result<i32, DecodeError> {
        Ok(i32::from_be_bytes(self.array::<4>()?))
    }

    fn string(&mut self) -> Result<String, DecodeError> {
        let length = self.u32()? as usize;
        let bytes = self.take(length)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| DecodeError::Truncated)
    }

    /// A string constant or atom, which may be WTF-8 rather than UTF-8.
    ///
    /// Not `string()`: a constant holding `"\uD800"` is not valid UTF-8, and treating that
    /// as a truncated blob would make a bundle that loads fine in one build fail in the
    /// next for no stated reason.
    fn wtf8(&mut self) -> Result<Wtf8, DecodeError> {
        let length = self.u32()? as usize;
        let bytes = self.take(length)?;
        Wtf8::from_wtf8_bytes(bytes).ok_or(DecodeError::Truncated)
    }
}

fn read_var(reader: &mut Reader<'_>) -> Result<VarDef, DecodeError> {
    let name = reader.string()?;
    let flags = reader.u8()?;
    let kind = var_kind_from_tag(reader.u8()?)?;
    let scope_level = reader.u32()?;
    let scope_next = match reader.u8()? {
        0 => None,
        1 => Some(reader.i32()?),
        other => return Err(DecodeError::BadTag("scope", other)),
    };
    Ok(VarDef {
        name,
        is_const: flags & 1 != 0,
        is_lexical: flags & 2 != 0,
        is_captured: flags & 4 != 0,
        kind,
        scope_level,
        scope_next,
    })
}

fn read_function(reader: &mut Reader<'_>) -> Result<Function, DecodeError> {
    let name = reader.string()?;
    let kind = kind_from_tag(reader.u8()?)?;
    let flags = reader.u8()?;
    let strict = flags & 1 != 0;
    let is_arrow = flags & 2 != 0;
    let has_parameter_expressions = flags & 4 != 0;
    let simple_parameter_list = flags & 8 != 0;
    let is_derived_constructor = flags & 16 != 0;
    let is_script_body = flags & 32 != 0;
    let capabilities = reader.u8()?;
    let new_target_allowed = capabilities & 1 != 0;
    let super_allowed = capabilities & 2 != 0;
    let super_call_allowed = capabilities & 4 != 0;
    let line = reader.u32()?;
    let column = reader.u32()?;
    let body_start = (reader.u32()?, reader.u32()?);

    let defined_args = reader.u32()?;
    let arg_count = reader.u32()? as usize;
    let mut args = Vec::with_capacity(arg_count);
    for _ in 0..arg_count {
        args.push(read_var(reader)?);
    }
    let var_count = reader.u32()? as usize;
    let mut vars = Vec::with_capacity(var_count);
    for _ in 0..var_count {
        vars.push(read_var(reader)?);
    }

    let closure_count = reader.u32()? as usize;
    let mut closure_vars = Vec::with_capacity(closure_count);
    for _ in 0..closure_count {
        let name = reader.string()?;
        let flags = reader.u8()?;
        let closure_type = closure_type_from_tag(reader.u8()?)?;
        let var_idx = reader.u16()?;
        closure_vars.push(ClosureVar {
            name,
            is_const: flags & 1 != 0,
            is_lexical: flags & 2 != 0,
            is_function_decl: flags & 4 != 0,
            closure_type,
            var_idx,
        });
    }

    let atom_count = reader.u32()? as usize;
    let mut atoms = Vec::with_capacity(atom_count);
    for _ in 0..atom_count {
        atoms.push(read_atom(reader)?);
    }

    let cpool_count = reader.u32()? as usize;
    let mut cpool = Vec::with_capacity(cpool_count);
    for _ in 0..cpool_count {
        cpool.push(read_constant(reader)?);
    }

    let code_length = reader.u32()? as usize;
    let code = reader.take(code_length)?.to_vec();
    let stack_size = reader.u32()?;
    let var_ref_count = reader.u32()?;
    let eval_site_count = reader.u32()? as usize;
    let mut eval_sites = Vec::with_capacity(eval_site_count);
    for _ in 0..eval_site_count {
        let line = reader.u32()?;
        let column = reader.u32()?;
        let end_line = reader.u32()?;
        let end_column = reader.u32()?;
        let binding_count = reader.u32()? as usize;
        let mut bindings = Vec::with_capacity(binding_count);
        for _ in 0..binding_count {
            let name = reader.string()?;
            let is_arg = reader.take(1)?[0] != 0;
            let index = reader.u32()?;
            let owner = reader.u32()?;
            let captured = reader.take(1)?[0] != 0;
            let read_only = reader.take(1)?[0];
            bindings.push(crate::bytecode::EvalVisible {
                name,
                is_arg,
                index,
                owner,
                captured,
                read_only,
            });
        }
        let arguments_allowed = reader.take(1)?[0] != 0;
        let private_count = reader.u32()? as usize;
        let mut private_names = Vec::with_capacity(private_count);
        for _ in 0..private_count {
            let name = reader.string()?;
            let kind = match reader.take(1)?[0] {
                0 => crate::bytecode::EvalPrivateKind::Field,
                1 => crate::bytecode::EvalPrivateKind::Method,
                2 => crate::bytecode::EvalPrivateKind::Getter,
                _ => crate::bytecode::EvalPrivateKind::Setter,
            };
            let setter = if reader.take(1)?[0] != 0 {
                Some(reader.string()?)
            } else {
                None
            };
            private_names.push(crate::bytecode::EvalPrivate { name, kind, setter });
        }
        eval_sites.push(crate::bytecode::EvalSite {
            line,
            column,
            end_line,
            end_column,
            bindings,
            private_names,
            arguments_allowed,
        });
    }
    let position_count = reader.u32()? as usize;
    let mut positions = Vec::with_capacity(position_count);
    for _ in 0..position_count {
        positions.push(LineCol {
            pc: reader.u32()?,
            line: reader.u32()?,
            column: reader.u32()?,
        });
    }
    // The harness fields, in the order `write_function` wrote them.
    let filename = read_optional_string(reader)?;
    let source = read_optional_string(reader)?;
    let module = read_module_meta(reader)?;
    Ok(Function {
        name,
        kind,
        strict,
        is_derived_constructor,
        is_script_body,
        is_arrow,
        new_target_allowed,
        super_allowed,
        super_call_allowed,
        has_parameter_expressions,
        simple_parameter_list,
        body_start,
        args,
        defined_args,
        vars,
        closure_vars,
        cpool,
        atoms,
        code,
        stack_size,
        positions,
        var_ref_count,
        source,
        line,
        column,
        filename,
        eval_sites,
        module,
    })
}

fn read_optional_string(reader: &mut Reader<'_>) -> Result<Option<String>, DecodeError> {
    match reader.u8()? {
        0 => Ok(None),
        1 => Ok(Some(reader.string()?)),
        other => Err(DecodeError::BadTag("optional string", other)),
    }
}

/// The one-byte encoding of an [`ImportPhase`](js_parse::ast::ImportPhase).
fn phase_tag(phase: js_parse::ast::ImportPhase) -> u8 {
    match phase {
        js_parse::ast::ImportPhase::Evaluation => 0,
        js_parse::ast::ImportPhase::Defer => 1,
        js_parse::ast::ImportPhase::Source => 2,
    }
}

fn read_phase_tag(tag: u8) -> Result<js_parse::ast::ImportPhase, DecodeError> {
    match tag {
        0 => Ok(js_parse::ast::ImportPhase::Evaluation),
        1 => Ok(js_parse::ast::ImportPhase::Defer),
        2 => Ok(js_parse::ast::ImportPhase::Source),
        other => Err(DecodeError::BadTag("import phase", other)),
    }
}

fn read_module_meta(reader: &mut Reader<'_>) -> Result<Option<Box<ModuleMeta>>, DecodeError> {
    match reader.u8()? {
        0 => return Ok(None),
        1 => {}
        other => return Err(DecodeError::BadTag("module", other)),
    }
    let request_count = reader.u32()? as usize;
    let mut requests = Vec::with_capacity(request_count);
    for _ in 0..request_count {
        let specifier = reader.string()?;
        let attribute_count = reader.u32()? as usize;
        let mut attributes = Vec::with_capacity(attribute_count);
        for _ in 0..attribute_count {
            let key = reader.string()?;
            let value = reader.string()?;
            attributes.push((key, value));
        }
        let phase = read_phase_tag(reader.u8()?)?;
        requests.push(ModuleRequest {
            specifier,
            attributes,
            phase,
        });
    }
    let import_count = reader.u32()? as usize;
    let mut imports = Vec::with_capacity(import_count);
    for _ in 0..import_count {
        let module = reader.u32()?;
        let name = reader.string()?;
        let var_idx = reader.u32()?;
        let is_star = reader.u8()? != 0;
        let phase = read_phase_tag(reader.u8()?)?;
        imports.push(ImportEntry {
            module,
            name,
            var_idx,
            is_star,
            phase,
        });
    }
    let export_count = reader.u32()? as usize;
    let mut exports = Vec::with_capacity(export_count);
    for _ in 0..export_count {
        exports.push(match reader.u8()? {
            0 => ExportEntry::Local {
                export_name: reader.string()?,
                var_idx: reader.u32()?,
            },
            1 => ExportEntry::Indirect {
                export_name: reader.string()?,
                module: reader.u32()?,
                import_name: reader.string()?,
            },
            2 => ExportEntry::Star {
                module: reader.u32()?,
            },
            3 => ExportEntry::StarAs {
                export_name: reader.string()?,
                module: reader.u32()?,
            },
            other => return Err(DecodeError::BadTag("export", other)),
        });
    }
    Ok(Some(Box::new(ModuleMeta {
        requests,
        imports,
        exports,
    })))
}

fn read_constant(reader: &mut Reader<'_>) -> Result<Constant, DecodeError> {
    match reader.u8()? {
        0 => Ok(Constant::Number(f64::from_bits(u64::from_be_bytes(
            reader.array::<8>()?,
        )))),
        1 => Ok(Constant::String(reader.wtf8()?)),
        2 => {
            let digits = reader.string()?;
            let radix = reader.u8()? as u32;
            Ok(Constant::BigInt { digits, radix })
        }
        3 => Ok(Constant::Function(Box::new(read_function(reader)?))),
        4 => {
            let site = reader.u32()?;
            let count = reader.u32()? as usize;
            let mut cooked = Vec::with_capacity(count);
            for _ in 0..count {
                cooked.push(match reader.u8()? {
                    0 => None,
                    1 => Some(reader.wtf8()?),
                    other => return Err(DecodeError::BadTag("template", other)),
                });
            }
            let raw_count = reader.u32()? as usize;
            let mut raw = Vec::with_capacity(raw_count);
            for _ in 0..raw_count {
                raw.push(reader.string()?);
            }
            Ok(Constant::Template { site, cooked, raw })
        }
        other => Err(DecodeError::BadTag("constant", other)),
    }
}

fn kind_tag(kind: FunctionKind) -> u8 {
    match kind {
        FunctionKind::Normal => 0,
        FunctionKind::Generator => 1,
        FunctionKind::Async => 2,
        FunctionKind::AsyncGenerator => 3,
    }
}

fn kind_from_tag(tag: u8) -> Result<FunctionKind, DecodeError> {
    Ok(match tag {
        0 => FunctionKind::Normal,
        1 => FunctionKind::Generator,
        2 => FunctionKind::Async,
        3 => FunctionKind::AsyncGenerator,
        other => return Err(DecodeError::BadTag("function kind", other)),
    })
}

fn var_kind_tag(kind: VarKind) -> u8 {
    match kind {
        VarKind::Normal => 0,
        VarKind::FunctionDecl => 1,
        VarKind::NewFunctionDecl => 2,
        VarKind::Catch => 3,
        VarKind::FunctionName => 4,
        VarKind::PrivateField => 5,
        VarKind::PrivateMethod => 6,
        VarKind::PrivateGetter => 7,
        VarKind::PrivateSetter => 8,
        VarKind::PrivateGetterSetter => 9,
        VarKind::GlobalFunctionDecl => 10,
        VarKind::Using => 11,
        VarKind::UsingMethod => 12,
        VarKind::With => 13,
        VarKind::LexicalCatch => 14,
    }
}

fn var_kind_from_tag(tag: u8) -> Result<VarKind, DecodeError> {
    Ok(match tag {
        0 => VarKind::Normal,
        1 => VarKind::FunctionDecl,
        2 => VarKind::NewFunctionDecl,
        3 => VarKind::Catch,
        4 => VarKind::FunctionName,
        5 => VarKind::PrivateField,
        6 => VarKind::PrivateMethod,
        7 => VarKind::PrivateGetter,
        8 => VarKind::PrivateSetter,
        9 => VarKind::PrivateGetterSetter,
        10 => VarKind::GlobalFunctionDecl,
        11 => VarKind::Using,
        12 => VarKind::UsingMethod,
        13 => VarKind::With,
        14 => VarKind::LexicalCatch,
        other => return Err(DecodeError::BadTag("variable kind", other)),
    })
}

fn closure_type_tag(kind: ClosureType) -> u8 {
    match kind {
        ClosureType::Local => 0,
        ClosureType::Arg => 1,
        ClosureType::Ref => 2,
        ClosureType::GlobalRef => 3,
        ClosureType::GlobalDecl => 4,
        ClosureType::Global => 5,
        ClosureType::ModuleDecl => 6,
        ClosureType::ModuleImport => 7,
    }
}

fn closure_type_from_tag(tag: u8) -> Result<ClosureType, DecodeError> {
    Ok(match tag {
        0 => ClosureType::Local,
        1 => ClosureType::Arg,
        2 => ClosureType::Ref,
        3 => ClosureType::GlobalRef,
        4 => ClosureType::GlobalDecl,
        5 => ClosureType::Global,
        6 => ClosureType::ModuleDecl,
        7 => ClosureType::ModuleImport,
        other => return Err(DecodeError::BadTag("closure type", other)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Function {
        Function {
            name: "<eval>".to_string(),
            kind: FunctionKind::Normal,
            strict: false,
            is_derived_constructor: false,
            is_arrow: false,
            is_script_body: true,
            new_target_allowed: false,
            super_allowed: true,
            super_call_allowed: false,
            has_parameter_expressions: false,
            simple_parameter_list: false,
            body_start: (1, 12),
            args: vec![],
            defined_args: 0,
            vars: vec![VarDef::var("<ret>"), VarDef::constant("k")],
            // A site with one binding of each shape, so the round trip covers the
            // table a direct `eval` depends on.
            eval_sites: vec![crate::bytecode::EvalSite {
                line: 3,
                column: 7,
                end_line: 3,
                end_column: 17,
                bindings: vec![
                    crate::bytecode::EvalVisible {
                        name: "a".to_string(),
                        is_arg: true,
                        index: 0,
                        owner: 0,
                        captured: false,
                        read_only: 0,
                    },
                    crate::bytecode::EvalVisible {
                        name: "b".to_string(),
                        is_arg: false,
                        index: 1,
                        owner: 0,
                        captured: true,
                        read_only: crate::bytecode::EvalVisible::READ_ONLY_CONST,
                    },
                ],
                // One private name of each shape the kind tag can take, and the setter
                // suffix, so the round trip covers all of it.
                private_names: vec![
                    crate::bytecode::EvalPrivate {
                        name: "#f".to_string(),
                        kind: crate::bytecode::EvalPrivateKind::Field,
                        setter: None,
                    },
                    crate::bytecode::EvalPrivate {
                        name: "#a".to_string(),
                        kind: crate::bytecode::EvalPrivateKind::Getter,
                        setter: Some("#a<set>".to_string()),
                    },
                ],
                arguments_allowed: false,
            }],
            closure_vars: vec![ClosureVar {
                name: "g".to_string(),
                is_const: false,
                is_lexical: false,
                is_function_decl: false,
                closure_type: ClosureType::GlobalDecl,
                var_idx: 0,
            }],
            cpool: vec![Constant::Number(1.5), Constant::String(Wtf8::new("s"))],
            // One of each kind, so the round trip covers the atom tag.
            atoms: vec![Atom::from_text("a"), Atom::from_text("2")],
            code: vec![0x2c, 0x00, 0x00],
            stack_size: 3,
            positions: vec![
                LineCol {
                    pc: 0,
                    line: 1,
                    column: 1,
                },
                LineCol {
                    pc: 2,
                    line: 3,
                    column: 7,
                },
            ],
            var_ref_count: 0,
            source: None,
            line: 1,
            column: 1,
            filename: None,
            module: None,
        }
    }

    #[test]
    fn round_trips() {
        let function = sample();
        let bytes = serialize(&function);
        let back = deserialize(&bytes).expect("decode");
        assert_eq!(back, function);
    }

    #[test]
    fn rejects_foreign_input() {
        assert_eq!(deserialize(b"JUNK\x00\x01"), Err(DecodeError::BadMagic));
    }

    #[test]
    fn rejects_a_future_version() {
        let mut bytes = serialize(&sample());
        bytes[4..6].copy_from_slice(&(VERSION + 1).to_be_bytes());
        assert_eq!(
            deserialize(&bytes),
            Err(DecodeError::BadVersion(VERSION + 1))
        );
    }

    #[test]
    fn rejects_truncated_input() {
        let bytes = serialize(&sample());
        assert_eq!(
            deserialize(&bytes[..bytes.len() - 1]),
            Err(DecodeError::Truncated)
        );
    }
}
