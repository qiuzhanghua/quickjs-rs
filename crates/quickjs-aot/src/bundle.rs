//! Bundling a module graph into one product.
//!
//! A product cannot parse and it may not read files, so everything the program can reach
//! has to travel inside it. That is the whole job: start at the entry module, ask the same
//! textual specifier rule the loader uses for each request, read that file, compile it to
//! bytecode (or keep its bytes, for a data module), and recurse.
//!
//! Three things make this more than a recursive `for` loop:
//!
//! * **Names, not paths.** A module's identity in the registry is the name `qjs -m` would
//!   have given it — `normalize_specifier(referrer_name, specifier)`. The bundle registers
//!   under exactly that name, so the product's imports land in the registry instead of on
//!   the filesystem. Recomputing names differently here (say, canonicalising paths) would
//!   produce a product that carries a module and cannot find it.
//! * **Cycles.** `a.js` importing `b.js` importing `a.js` is legal and must not recurse
//!   forever; a module is marked seen *before* its requests are walked.
//! * **Data modules.** A `with { type: "json" }` import is a value, not code: the bytes are
//!   kept and handed to `register_data_module`.
//!
//! What is *not* bundled: a dynamic `import()` whose argument is not a literal. It cannot
//! be, without running the program — the reference has the same hole, and the product
//! reports it the way a script would ("could not load module filename") rather than
//! pretending the module is there.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use js_parse::normalize_specifier;

/// One module in the bundle.
#[derive(Debug)]
pub enum Bundled {
    /// A JavaScript module, compiled to bytecode.
    Script {
        /// The name the registry knows it by.
        name: String,
        /// `serialize` output.
        bytes: Vec<u8>,
    },
    /// A JSON, text or bytes module: the file's contents, and what decided the kind.
    Data {
        /// The name the registry knows it by.
        name: String,
        /// The file's bytes.
        source: Vec<u8>,
        /// `with { type: … }`, or empty when the name's extension decides.
        attributes: Vec<(String, String)>,
    },
}

impl Bundled {
    /// The name this module is registered under.
    pub fn name(&self) -> &str {
        match self {
            Bundled::Script { name, .. } => name,
            Bundled::Data { name, .. } => name,
        }
    }
}

/// A whole program, ready to embed.
#[derive(Debug)]
pub struct Bundle {
    /// Every module reachable from the entry, dependency first.
    pub modules: Vec<Bundled>,
    /// The entry module's name.
    pub entry: String,
    /// The entry module's bytecode.
    pub entry_bytes: Vec<u8>,
    /// Things worth saying but not worth failing over.
    pub warnings: Vec<String>,
}

/// Compile `entry` and everything it can import.
///
/// `extra` is `qjsc -D`: modules that nothing imports statically but the program is expected
/// to reach anyway (a worker, a module a script loads by name). They are bundled by the
/// name given on the command line, which is also the path they are read from — the same
/// rule the reference uses.
pub fn bundle(entry: &Path, keep_source: bool, extra: &[PathBuf]) -> Result<Bundle, String> {
    let entry_name = entry.display().to_string();
    let entry_source = read(entry)?;
    let entry_bytes = compile_module(&entry_source, &entry_name, keep_source)?;

    let mut walker = Walker {
        modules: Vec::new(),
        seen: BTreeMap::new(),
        keep_source,
        warnings: Vec::new(),
    };
    walker.walk_requests(&entry_bytes, &entry_name)?;
    walker.walk_extras(extra, &entry_name);

    Ok(Bundle {
        modules: walker.modules,
        entry: entry_name,
        entry_bytes,
        warnings: walker.warnings,
    })
}

/// `-D` for a *script* entry: modules a script reaches by name, which nothing imports.
///
/// A script has no requests of its own to walk, so this is the `-D` half of [`bundle`] on
/// its own. Failures are warnings rather than errors: a broken `-D` module makes the
/// product's `import()` fail at run time, exactly as it would for a script, and refusing to
/// build would be a worse trade than saying what is wrong.
pub fn bundle_extras(extra: &[PathBuf], keep_source: bool) -> (Vec<Bundled>, Vec<String>) {
    let mut walker = Walker {
        modules: Vec::new(),
        seen: BTreeMap::new(),
        keep_source,
        warnings: Vec::new(),
    };
    for path in extra {
        let name = path.display().to_string();
        if let Err(message) = walker.walk_extra(path, &name) {
            walker.warnings.push(format!("-D {name}: {message}"));
        }
    }
    (walker.modules, walker.warnings)
}

/// The recursion, with the bookkeeping that makes a cycle terminate.
struct Walker {
    modules: Vec<Bundled>,
    /// Name -> whether it is already bundled. A `BTreeMap` rather than a `HashSet` so the
    /// bundle's order is stable, which keeps two builds of the same program identical.
    seen: BTreeMap<String, ()>,
    keep_source: bool,
    warnings: Vec<String>,
}

impl Walker {
    /// Bundle every request of the module whose bytecode is `bytes`.
    ///
    /// The requests come out of the module's own tables, so this asks the same question the
    /// runtime will: "what does this module import?". Reading them from the *source* would
    /// be a second parser for the import syntax.
    fn walk_requests(&mut self, bytes: &[u8], name: &str) -> Result<(), String> {
        let code = js_compile::serialize::deserialize(bytes)
            .map_err(|error| format!("{name}: {error}"))?;
        let requests = match code.module.as_ref() {
            Some(meta) => meta.requests.clone(),
            None => Vec::new(),
        };
        for request in requests {
            let resolved = normalize_specifier(name, &request.specifier);
            if self.seen.contains_key(&resolved) {
                continue;
            }
            // Marked before the walk, not after: a cycle would otherwise recurse until the
            // stack ran out, and a diamond would bundle a module twice.
            self.seen.insert(resolved.clone(), ());
            let path = PathBuf::from(&resolved);
            if is_data(&resolved, &request.attributes) {
                // Bytes, not text: `with { type: "bytes" }` is arbitrary binary, and a
                // UTF-8 check here would reject a perfectly good data module.
                let source = read_bytes(&path)?;
                self.modules.push(Bundled::Data {
                    name: resolved,
                    source,
                    attributes: request.attributes,
                });
            } else {
                self.walk_script(&resolved)?;
            }
        }
        Ok(())
    }

    /// Bundle one JavaScript module and everything it imports.
    fn walk_script(&mut self, name: &str) -> Result<(), String> {
        let source = read(Path::new(name))?;
        let bytes = compile_module(&source, name, self.keep_source)?;
        self.modules.push(Bundled::Script {
            name: name.to_string(),
            bytes: bytes.clone(),
        });
        self.walk_requests(&bytes, name)
    }

    /// `-D`, for a module entry: every extra module, and the warning each one may deserve.
    fn walk_extras(&mut self, extra: &[PathBuf], entry_name: &str) {
        for path in extra {
            let name = path.display().to_string();
            // `-D`'s argument is both the file to read and the name to register, which is
            // the reference's rule — and it is a footgun: `-D ./dep.js` registers
            // `./dep.js`, while `import("./dep.js")` from the entry resolves to `dep.js`.
            // The build succeeds and the product fails at run time, so say it now.
            let resolved = normalize_specifier(entry_name, &name);
            if resolved != name {
                self.warnings.push(format!(
                    "-D {name}: registered under that exact name, but an import of a \
                     relative specifier from {entry_name} resolves to '{resolved}'. \
                     Pass -D {resolved} if that is what the program asks for."
                ));
            }
            if let Err(message) = self.walk_extra(path, &name) {
                self.warnings.push(format!("-D {name}: {message}"));
            }
        }
    }

    /// `-D`: a module by path, plus its own dependencies.
    fn walk_extra(&mut self, path: &Path, name: &str) -> Result<(), String> {
        if self.seen.contains_key(name) {
            return Ok(());
        }
        self.seen.insert(name.to_string(), ());
        // `-D` has no `with { type: … }`, so the extension decides — the same rule the
        // loader applies when nothing is declared.
        if is_data(name, &[]) {
            self.modules.push(Bundled::Data {
                name: name.to_string(),
                source: read_bytes(path)?,
                attributes: Vec::new(),
            });
            return Ok(());
        }
        let source = read(path)?;
        let bytes = compile_module(&source, name, self.keep_source)?;
        self.modules.push(Bundled::Script {
            name: name.to_string(),
            bytes: bytes.clone(),
        });
        self.walk_requests(&bytes, name)
    }
}

/// Whether a module is a value rather than code.
///
/// Kept in step with the engine's own rule (`module_kind`): a declared `with { type }` wins,
/// and otherwise only `.json` is data. Anything else — `.txt` imported without `type: "text"`
/// — is JavaScript, which is what the reference does too (and what makes the failure a
/// parse error rather than a silently-wrong value).
fn is_data(name: &str, attributes: &[(String, String)]) -> bool {
    if let Some((_, kind)) = attributes.iter().find(|(key, _)| key == "type") {
        return matches!(kind.as_str(), "json" | "json5" | "text" | "bytes");
    }
    name.ends_with(".json")
}

fn read_bytes(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|error| {
        format!(
            "could not load module filename '{}': {}",
            path.display(),
            super::io_error(&error)
        )
    })
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|error| {
        format!(
            "could not load module filename '{}': {}",
            path.display(),
            super::io_error(&error)
        )
    })
}

/// Compile one module source to a blob named `name`.
fn compile_module(source: &str, name: &str, keep_source: bool) -> Result<Vec<u8>, String> {
    let program =
        js_parse::parse_module(source).map_err(|error| format!("{name}: {}", error.message))?;
    let mut code = js_compile::compile_module(&program)
        .map_err(|error| format!("{name}: {}", error.message))?;
    code.set_filename(name);
    if keep_source {
        code.source = Some(source.to_string());
    }
    Ok(js_compile::serialize::serialize_with(
        &code,
        js_compile::serialize::Options { keep_source },
    ))
}
