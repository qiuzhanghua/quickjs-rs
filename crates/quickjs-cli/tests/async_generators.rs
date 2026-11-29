//! Differential test: async generators and `yield*`, run against the reference.
//!
//! An async generator is not a function that answers promises — it is a **queue**. Every
//! `next`/`return`/`throw` is a request, served in order, and an `await` inside the body
//! suspends the *driver* without ending the request that is being served. That is why the
//! cases below call `next()` several times back to back before any of them settle: the
//! protocol's observable behaviour lives precisely in what happens then.
//!
//! Delegation (`yield*`) adds three more claims of its own: an async iterator is reached
//! through `@@asyncIterator`, each step's result is awaited, and a `throw()` from the caller
//! is forwarded into the inner iterator's `throw` rather than raised at the yield.
//!
//! Every case is compared as a whole `qjs` run — stdout, stderr and exit status.

use quickjs_conformance::{Case, Engine, Harness, locate_oracle};
use std::path::PathBuf;

fn candidate() -> Engine {
    Engine::new("rust", env!("CARGO_BIN_EXE_qjs"))
}

/// A directory of script cases, removed when dropped.
struct Scripts(Vec<Case>, PathBuf);

impl Drop for Scripts {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

fn scripts(tag: &str, sources: &[&str]) -> Scripts {
    let mut dir = std::env::temp_dir();
    dir.push(format!(
        "quickjs-rs-async-generators-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let cases = sources
        .iter()
        .enumerate()
        .map(|(index, source)| {
            let path = dir.join(format!("case{index}.js"));
            std::fs::write(&path, source).expect("write the case");
            Case::script(path)
        })
        .collect();
    Scripts(cases, dir)
}

fn compare(tag: &str, cases: &[&str]) {
    let Some(oracle_path) = locate_oracle() else {
        eprintln!("skipping: no reference qjs found (run scripts/setup-oracle.sh)");
        return;
    };
    let scripts = scripts(tag, cases);
    let harness = Harness::new(candidate(), Engine::new("reference", oracle_path));
    let report = harness.run(&scripts.0);
    assert!(!report.has_failures(), "{}", report.summary());
}

/// `yield` settles its value before handing it out, and `return` does the same.
#[test]
fn an_async_generator_awaits_what_it_yields() {
    compare(
        "yields",
        &[
            "async function* g(){ yield 1 } g().next().then(r => print(JSON.stringify(r)))",
            "async function* g(){ yield Promise.resolve(2) } g().next().then(r => print(r.value, r.value instanceof Promise))",
            "async function* g(){ return Promise.resolve(3) } g().next().then(r => print(JSON.stringify(r)))",
            // A rejected yield throws *at the yield*, so the body's own `try` sees it.
            "async function* g(){ try { yield Promise.reject(new Error('x')) } catch (e) { print('caught', e.message) } } var it = g(); it.next().then(r => print('first', r.done), e => print('rej', e.message)); it.next().then(r => print('second', r.done))",
            // Not a thenable: no extra tick, and the value goes through untouched.
            "async function* g(){ yield {then: 1} } g().next().then(r => print(r.value.then))",
        ],
    );
}

/// Requests are served in order, one at a time.
#[test]
fn the_requests_are_a_queue() {
    compare(
        "queue",
        &[
            // Three calls before anything settles: each value reaches *its* yield.
            "async function* g(){ var a = yield 1; print('a', JSON.stringify(a)); var b = yield a; print('b', JSON.stringify(b)) } var it = g(); it.next(); it.next({x: 42}); it.next({y: 39})",
            // The promises settle in call order, not in completion order.
            "async function* g(){ var a = yield 1; var b = yield a; yield b } var it = g(); it.next().then(r => print('1', JSON.stringify(r))); it.next({x: 42}).then(r => print('2', JSON.stringify(r))); it.next({y: 39}).then(r => print('3', JSON.stringify(r)))",
            // A nested `yield yield`: the inner one's value is what the outer yields.
            "var gen = async function*() { yield { ...yield, y: 1, ...yield yield } }; var it = gen(); it.next(); it.next({x: 42}); it.next({x: 'lol'}); it.next({y: 39}).then(r => print(JSON.stringify(r)));",
            // `throw` while an earlier request is still in flight queues behind it.
            "async function* g(){ try { yield 1 } catch (e) { print('caught', e) } } var it = g(); it.next(); it.throw('X').then(r => print(JSON.stringify(r)))",
            // A `return` mid-queue runs the `finally` and finishes the queue.
            "async function* g(){ try { yield 1; yield 2 } finally { print('finally') } } var it = g(); it.next(); it.return(9).then(r => print(JSON.stringify(r))); it.next().then(r => print(JSON.stringify(r)))",
        ],
    );
}

/// `yield*` in an async generator speaks the *async* iteration protocol.
#[test]
fn yield_star_delegates_asynchronously() {
    compare(
        "delegate",
        &[
            // A synchronous iterable is still reached through the `@@iterator` fallback,
            // and each value comes out settled.
            "async function* g(){ yield* [1,2,3] } (async()=>{ var a = []; for await (const v of g()) a.push(v); print(a.join(',')) })()",
            "async function* g(){ yield* [Promise.resolve(2)] } g().next().then(r => print(r.value, r.value instanceof Promise))",
            // A real async iterator, stepped through `.next()` promises.
            "async function* g(){ yield* { [Symbol.asyncIterator]() { let i = 0; return { next(){ return Promise.resolve({value: i++, done: i > 2}) } } } } } (async()=>{ var a = []; for await (const v of g()) a.push(v); print(a.join(',')) })()",
            // The delegate's return value is the `yield*` expression's value.
            "async function* g(){ var r = yield* [1]; print('delegate returned', JSON.stringify(r)) } (async()=>{ await g().next(); })()",
            // `return()` closes the inner iterator, and the `finally` still runs.
            "async function* g(){ try { yield* [1,2] } finally { print('finally') } } (async()=>{ var it = g(); await it.next(); print(JSON.stringify(await it.return(7))) })()",
            "async function* g(){ yield* { [Symbol.asyncIterator]() { let i = 0; return { next(){ return Promise.resolve({value: i++, done: i > 2}) }, return(){ print('closed'); return Promise.resolve({done:true}) } } } } } (async()=>{ var it = g(); print('first', (await it.next()).value); print(JSON.stringify(await it.return(9))) })()",
        ],
    );
}

/// A `throw()` at a `yield*` goes into the inner iterator, not into the body's `catch`.
#[test]
fn a_throw_is_forwarded_to_the_delegate() {
    compare(
        "forward",
        &[
            // `inner throw` must print: the exception reaches the delegate's `throw`.
            "function* g(){ try { yield* { [Symbol.iterator](){return this}, next(){return {done:false,value:1}}, throw(){ print('inner throw'); return {done:true, value:99} } } } catch(e) { print('caught', e) } } var it = g(); print(JSON.stringify(it.next())); print(JSON.stringify(it.throw('X')))",
            "async function* g(){ try { yield* { [Symbol.asyncIterator](){return this}, next(){return Promise.resolve({done:false,value:1})}, throw(){ print('inner throw'); return Promise.resolve({done:true}) } } } catch(e) { print('caught', e) } } (async()=>{ var it = g(); print(JSON.stringify(await it.next())); print(JSON.stringify(await it.throw('X'))) })()",
            // No `throw` method on the inner iterator: a TypeError, per §7.4.7.
            "function* g(){ try { yield* [1,2] } catch (e) { print(e.name) } } var it = g(); it.next(); print(JSON.stringify(it.throw('X')))",
            // A `throw` at a plain `yield` is *not* forwarded — it is raised at the yield.
            "async function* g(){ try { yield 1 } catch (e) { print('caught', e) } } (async()=>{ var it = g(); await it.next(); print(JSON.stringify(await it.throw('X'))) })()",
        ],
    );
}

/// A finished generator answers its queue without running.
#[test]
fn a_finished_generator_still_answers() {
    compare(
        "finished",
        &[
            "async function* g(){} (async()=>{ var it = g(); print(JSON.stringify(await it.next())); print(JSON.stringify(await it.next())); print(JSON.stringify(await it.return(7))) })()",
            // `return(v)` on a finished generator awaits `v` before answering.
            "async function* g(){} (async()=>{ var it = g(); await it.next(); print(JSON.stringify(await it.return(Promise.resolve(5)))) })()",
            "async function* g(){ return 1 } (async()=>{ var it = g(); print(JSON.stringify(await it.next())); try { await it.throw(new Error('t')) } catch (e) { print('rejected', e.message) } })()",
        ],
    );
}

/// The loop that delegates to an async iterator closes it only on an abrupt exit.
#[test]
fn for_await_closes_the_iterator_only_when_it_must() {
    compare(
        "for-await",
        &[
            // Normal completion does **not** call `return` (§7.4.6's close is only for
            // break/return/throw), and `break` does.
            "var closed = 0; var it = { [Symbol.asyncIterator]() { let i = 0; return { next(){ return Promise.resolve({value: i++, done: i > 2}) }, return(){ closed++; return Promise.resolve({done:true}) } } } }; async function* g(){ for await (const x of it) { } } (async()=>{ for await (const x of g()) {} print('normal', closed) })()",
            "var closed = 0; var it = { [Symbol.asyncIterator]() { return { next(){ return Promise.resolve({value: 1, done: false}) }, return(){ closed++; return Promise.resolve({done:true}) } } } }; async function* g(){ for await (const x of it) { break } } (async()=>{ for await (const x of g()) {} print('break', closed) })()",
            // Destructuring in the head, with a rest element.
            "async function* src(){ yield [1,2,3]; yield [4,5] } (async()=>{ for await (const [a, ...rest] of src()) print(a, JSON.stringify(rest)) })()",
        ],
    );
}

/// `super()` inside an arrow reads the enclosing function's constructor, not the arrow's.
#[test]
fn super_in_an_arrow_outlives_the_constructor() {
    compare(
        "super-arrow",
        &[
            // The arrow is called synchronously, from inside the constructor.
            "class B{} class C extends B { constructor(){ var f = () => super(); f(); this.x = 1 } } print(new C().x)",
            // The arrow escapes and is called back from the constructor's `return` path —
            // it is still the *constructor's* `super` that runs.
            "var iter = { [Symbol.iterator]() { return this }, next() { return {done:false} }, return() { this.f(); return {done:true} } }; class C extends class {} { constructor() { iter.f = () => super(); for (var k of iter) { return; } } } print(typeof new C())",
            // `new.target` inherits the same way.
            "class B{} class C extends B { constructor(){ var f = () => new.target; print(f() === C) } } new C()",
        ],
    );
}
