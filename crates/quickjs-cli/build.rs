//! `-rdynamic`, so a native module's `.so` can resolve its `JS_*` symbols against `qjs`.
//!
//! A module like `point.so` is compiled *without* `-lquickjs`: upstream's rule is
//!
//! ```make
//! tests/bjson.so: tests/bjson.pic.o
//!         $(CC) $(LDFLAGS) -shared -o $@ $^ $(LIBS)
//! ```
//!
//! so every `JS_*` stays undefined and is resolved at `dlopen` time from the host process.
//! That works only if the host exports them in its *dynamic* symbol table — which a Rust
//! binary does not by default, because Rust links with `--gc-sections` and marks its own
//! symbols hidden. `-rdynamic` is the linker flag that says "put the exported symbols in
//! `.dynsym`".
//!
//! The reference's `qjs` gets the same thing from `-Wl,--export-dynamic` in its Makefile.
//!
//! This is not optional and it is not cosmetic: without it, loading `point.so` fails with
//! `undefined symbol: JS_NewClass` and the failure looks like a broken module rather than a
//! missing linker flag.
fn main() {
    // `quickjs-capi` compiles to `libquickjs.so` / `.a`; the CLI links the rlib, so the
    // symbols are in the binary but, without this flag, not in its dynamic table.
    println!("cargo:rustc-link-arg=-rdynamic");
    println!("cargo:rerun-if-changed=build.rs");
}
