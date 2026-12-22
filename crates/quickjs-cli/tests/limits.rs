//! `--memory-limit` and `--stack-size`, against the reference.
//!
//! Both options used to be parsed, advertised in `--help`, and then refused with `not
//! implemented yet` — the honest thing at the time, because accepting them silently would
//! have been a promise the engine could not keep. These tests are what makes them real:
//! each one runs a script the option is supposed to stop, on both engines, and compares.
//!
//! Two properties are worth naming because they are what a limit is *for*:
//!
//! * **It stops the program.** A runaway allocation or recursion must end with an exception
//!   the script can catch, not with the machine swapping.
//! * **It stops it in the same place as the reference, in the same shape.** The message, the
//!   error's *class* (`InternalError`, which is what `catch (e) { e.name }` sees) and the
//!   exit status all match. The *depth* differs for a stated reason — see
//!   `docs/m12-plan.md` — so the stack tests compare a derived quantity, not a constant.

use std::path::PathBuf;
use std::process::Command;

fn qjs() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_qjs"))
}

fn oracle() -> Option<PathBuf> {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.pop();
    path.push("oracle");
    path.push("quickjs-master");
    path.push("qjs");
    path.is_file().then_some(path)
}

/// A scratch directory, removed when dropped.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let mut path = std::env::temp_dir();
        path.push(format!("quickjs-rs-limits-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("scratch dir");
        Scratch(path)
    }

    fn script(&self, source: &str) -> PathBuf {
        let path = self.0.join("case.js");
        std::fs::write(&path, source).expect("write the script");
        path
    }
}

/// stdout, stderr and exit status.
fn run(program: &PathBuf, args: &[&str]) -> (String, String, i32) {
    let output = Command::new(program).args(args).output().expect("run");
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.code().unwrap_or(-1),
    )
}

/// Run `source` on both engines with the same options and compare what the user sees.
///
/// The comparison is exact for stdout and the exit status, and stderr is compared up to the
/// stack trace: both engines print the same first line, and the frames below it name the
/// same file and differ only in how many there are — the depth difference documented above.
fn assert_same_as_reference(tag: &str, source: &str, options: &[&str]) {
    let scratch = Scratch::new(tag);
    let script = scratch.script(source);
    let script_path = script.display().to_string();
    let mut args: Vec<&str> = options.to_vec();
    args.push(&script_path);

    let ours = run(&qjs(), &args);
    assert_eq!(ours.2, expected_exit(tag), "exit status: {tag}\n{}", ours.1);

    let Some(oracle) = oracle() else {
        eprintln!("skipping the oracle half of {tag}: no reference build");
        return;
    };
    let theirs = run(&oracle, &args);
    assert_eq!(ours.0, theirs.0, "stdout: {tag}");
    assert_eq!(
        first_line(&ours.1),
        first_line(&theirs.1),
        "stderr's first line: {tag}"
    );
    assert_eq!(ours.2, theirs.2, "exit status: {tag}");
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or("")
}

/// What each case is expected to exit with. A caught limit is a clean run; an uncaught one
/// is status 1 in both engines.
fn expected_exit(tag: &str) -> i32 {
    if tag.starts_with("uncaught") { 1 } else { 0 }
}

#[test]
fn a_memory_limit_stops_a_runaway_allocation() {
    // The failure this option exists for: an unbounded loop that allocates until the
    // machine gives up. The script catches the error, so the *shape* of the failure is
    // visible on stdout: `InternalError out of memory`.
    assert_same_as_reference(
        "memory-objects",
        r#"
        var keep = [];
        try { for (;;) keep.push({ n: keep.length }) }
        catch (e) { print("caught:", e.name, "|", e.message) }
        "#,
        &["--memory-limit", "1M"],
    );
}

#[test]
fn a_memory_limit_counts_array_elements() {
    // The case that a box-only accounting misses entirely: `a.push(1.5)` allocates one
    // object and then gigabytes of element slots. The limit was decorative until the
    // elements were counted, and this is the test that says so.
    assert_same_as_reference(
        "memory-elements",
        r#"
        var keep = [];
        try { for (;;) keep.push(1.5) }
        catch (e) { print("caught:", e.name, "|", e.message) }
        "#,
        &["--memory-limit", "1M"],
    );
}

#[test]
fn a_memory_limit_counts_string_bytes() {
    assert_same_as_reference(
        "memory-strings",
        r#"
        var text = "xxxxxxxxxxxxxxxx";
        try { for (;;) text += text }
        catch (e) { print("caught:", e.name, "|", e.message) }
        "#,
        &["--memory-limit", "1M"],
    );
}

#[test]
fn an_uncaught_out_of_memory_exits_one() {
    assert_same_as_reference(
        "uncaught-memory",
        r#"
        var keep = [];
        for (;;) keep.push({ n: keep.length });
        "#,
        &["--memory-limit", "1M"],
    );
}

/// A script that stays inside its limit must not be stopped by it — the control case. A
/// limit that fires early is as wrong as one that never fires.
#[test]
fn a_script_within_its_limit_runs_to_completion() {
    let scratch = Scratch::new("within-limit");
    let script = scratch.script(
        r#"
        var total = 0;
        for (var i = 0; i < 100000; i++) total += i;
        print("total", total);
        "#,
    );
    let (stdout, stderr, code) = run(
        &qjs(),
        &["--memory-limit", "4M", &script.display().to_string()],
    );
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, "total 4999950000\n");
}

/// The limit is about *live* memory: a script that fills it, catches the error, drops the
/// reference and carries on must be able to. The reference behaves this way (a failed
/// `js_malloc` collects and retries), and an engine that latched the failure would make
/// `try { … } catch` useless here.
#[test]
fn recovering_from_out_of_memory_is_possible() {
    assert_same_as_reference(
        "memory-recovery",
        r#"
        var keep = [];
        try { for (;;) keep.push(1.5) } catch (e) { }
        keep = null;
        var after = 0;
        for (var i = 0; i < 1000; i++) after += i;
        print("after", after);
        "#,
        &["--memory-limit", "1M"],
    );
}

/// A stack overflow is an `InternalError` the script can catch, and its message is the
/// reference's — not V8's, which is what this engine threw before M12a (and it threw it as
/// a *string*, so `e.name` was `undefined`).
#[test]
fn a_stack_limit_raises_a_catchable_internal_error() {
    assert_same_as_reference(
        "stack-catch",
        r#"
        try { (function f() { return f() })() }
        catch (e) { print("caught:", e.name, "|", e.message, "|", e instanceof InternalError) }
        "#,
        &["--stack-size", "100k"],
    );
}

#[test]
fn an_uncaught_stack_overflow_exits_one() {
    assert_same_as_reference(
        "uncaught-stack",
        r#"
        (function f() { return f() })();
        "#,
        &["--stack-size", "100k"],
    );
}

/// The depth must follow the option. Measured on both engines: the reference rations its C
/// stack (≈528 bytes a frame, ~1985 frames per MB) and this engine rations frame state
/// (≈264 bytes a frame, ~3970 per MB), so the counts differ by a factor of about two and
/// the *direction* is what the test asserts. The reason is in `docs/m12-plan.md`; a test
/// that pinned our number to theirs would be asserting a coincidence.
#[test]
fn the_depth_follows_the_stack_size() {
    let source = r#"
        var d = 0;
        try { (function f() { d++; f() })() } catch (e) { }
        print(d);
        "#;
    let scratch = Scratch::new("stack-depth");
    let script = scratch.script(source);
    let path = script.display().to_string();

    let depth = |size: &str| -> usize {
        let (stdout, stderr, code) = run(&qjs(), &["--stack-size", size, &path]);
        assert_eq!(code, 0, "{stderr}");
        stdout.trim().parse().expect("a depth")
    };
    let small = depth("64k");
    let large = depth("256k");
    assert!(
        small * 3 < large,
        "four times the budget must allow many more frames: 64k -> {small}, 256k -> {large}"
    );

    // And the same direction on the reference, so the comparison is not vacuous.
    let Some(oracle) = oracle() else {
        eprintln!("skipping the oracle half: no reference build");
        return;
    };
    let reference_depth = |size: &str| -> usize {
        let (stdout, _, _) = run(&oracle, &["--stack-size", size, &path]);
        stdout.trim().parse().expect("a depth")
    };
    assert!(reference_depth("64k") < reference_depth("256k"));
}

/// Without `--stack-size` the reference uses `JS_DEFAULT_STACK_SIZE` (1 MB), and a runaway
/// recursion still has to end in an exception rather than a process abort. Ours must too:
/// frames live on the heap, so there is no Rust stack to overflow, but the budget still has
/// to be finite.
#[test]
fn the_default_stack_budget_is_finite() {
    let scratch = Scratch::new("stack-default");
    let script = scratch.script(
        r#"
        var d = 0;
        try { (function f() { d++; f() })() } catch (e) { print(e.message) }
        "#,
    );
    let (stdout, stderr, code) = run(&qjs(), &[&script.display().to_string()]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, "stack overflow\n");
}

/// Typed arrays and ArrayBuffers are script-sized requests too: before the length was
/// bounded, `new Uint8Array(100_000_000)` ignored a 4M limit and went straight to the
/// allocator. Both shapes have to stop at the same limit and with the same error as the
/// reference.
#[test]
fn array_buffer_allocations_respect_the_memory_limit() {
    assert_same_as_reference(
        "memory-array-buffer",
        r#"
        for (const make of [
            () => new ArrayBuffer(100000000),
            () => new Uint8Array(100000000),
        ]) {
            try { make() } catch (e) { print(e.name, "|", e.message) }
        }
        "#,
        &["--memory-limit", "4M"],
    );
}

/// The index limit is not the machine's allocation limit: lengths above `INT32_MAX` are
/// `RangeError`s, never a wrapped negative `.byteLength` or `.length`. `maxByteLength` has
/// the same boundary and its own message.
#[test]
fn array_buffer_lengths_above_the_index_limit_are_range_errors() {
    assert_same_as_reference(
        "array-buffer-index-limit",
        r#"
        const cases = [
            () => new ArrayBuffer(4294967296),
            () => new ArrayBuffer(2147483648),
            () => new Uint8Array(3000000000),
            () => new ArrayBuffer(0, { maxByteLength: 4294967296 }),
        ];
        for (const make of cases) {
            try { make() } catch (e) { print(e.name, "|", e.message) }
        }
        "#,
        &[],
    );
}

/// A failed construction must not leave the context poisoned. The reference throws a
/// catchable error and the next allocation in the same script still works; an engine that
/// aborts, or that latches the failure, fails this case.
#[test]
fn a_failed_array_buffer_allocation_leaves_the_context_usable() {
    assert_same_as_reference(
        "memory-array-buffer-recovery",
        r#"
        try { new ArrayBuffer(100000000) } catch (e) { print(e.name, "|", e.message) }
        const b = new ArrayBuffer(16);
        const v = new Uint8Array(b);
        v[3] = 42;
        print(b.byteLength, v[3]);
        "#,
        &["--memory-limit", "4M"],
    );
}

/// Recursive generators and recursive async functions consume frames without a plain
/// function-call loop; the stack budget has to cover both the same way the reference does.
#[test]
fn the_stack_limit_covers_recursive_generators_and_async() {
    assert_same_as_reference(
        "stack-generator",
        r#"
        function* g(n) { yield n; yield* g(n + 1) }
        try { for (const x of g(0)) {} }
        catch (e) { print(e.name, "|", e.message) }
        "#,
        &["--stack-size", "64k"],
    );
    assert_same_as_reference(
        "stack-async",
        r#"
        async function f() { await f() }
        f().catch(e => print(e.name, "|", e.message));
        "#,
        &["--stack-size", "64k"],
    );
}
