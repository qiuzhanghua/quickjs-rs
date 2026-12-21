//! The standard library, asserted against fixed expectations.
//!
//! Every expected string was taken from the reference implementation
//! (`qjs -e …`). The file is organised by the object the behaviour belongs to, and
//! states the rules that are easy to get subtly wrong rather than restating the
//! happy path.

fn eval(source: &str) -> String {
    let rt = quickjs::Runtime::new();
    let mut ctx = quickjs::Context::new(&rt);
    match ctx.eval(source) {
        Ok(_) => ctx.output().to_string(),
        Err(error) => panic!(
            "{source:?} failed: {error}\noutput so far:\n{}",
            ctx.output()
        ),
    }
}

fn value(source: &str) -> String {
    let rt = quickjs::Runtime::new();
    let mut ctx = quickjs::Context::new(&rt);
    match ctx.eval(source) {
        Ok(value) => value.to_js_string(),
        Err(error) => panic!("{source:?} failed: {error}"),
    }
}

fn throws(source: &str) -> String {
    let rt = quickjs::Runtime::new();
    let mut ctx = quickjs::Context::new(&rt);
    match ctx.eval(source) {
        Ok(_) => panic!("{source:?} should have thrown"),
        Err(error) => error.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Object
// ---------------------------------------------------------------------------

#[test]
fn object_keys_order_integers_first() {
    // The specification's order: integer-like keys ascending, then the rest in
    // insertion order. `for-in` and `Object.keys` share it.
    assert_eq!(
        eval("print(Object.keys({b:1,2:1,1:1}))"),
        "[ \"1\", \"2\", \"b\" ]\n"
    );
    assert_eq!(eval("print(Object.keys({z:1,a:2}))"), "[ \"z\", \"a\" ]\n");
    assert_eq!(eval("print(Object.keys([7,8]))"), "[ \"0\", \"1\" ]\n");
}

#[test]
fn object_tostring_uses_the_tag_not_the_class_field() {
    assert_eq!(
        eval("print(Object.prototype.toString.call([]))"),
        "[object Array]\n"
    );
    assert_eq!(
        eval(
            "print(Object.prototype.toString.call(null), Object.prototype.toString.call(undefined))"
        ),
        "[object Null] [object Undefined]\n"
    );
    assert_eq!(eval("print(String({}))"), "[object Object]\n");
}

#[test]
fn object_is_differs_from_strict_equals_only_on_nan_and_zero() {
    assert_eq!(
        eval("print(Object.is(1,1), Object.is(NaN,NaN), Object.is(0,-0), 0 === -0, NaN === NaN)"),
        "true true false true false\n"
    );
}

#[test]
fn define_property_defaults_every_attribute_to_false() {
    // A descriptor that omits `writable`/`enumerable`/`configurable` gets `false` for
    // each, which is why `defineProperty` can create an invisible property.
    assert_eq!(
        eval("var o={}; Object.defineProperty(o,'x',{value:1}); print(o.x, Object.keys(o).length)"),
        "1 0\n"
    );
    assert_eq!(
        eval(
            "var o={}; Object.defineProperty(o,'x',{value:1,enumerable:true}); print(Object.keys(o))"
        ),
        "[ \"x\" ]\n"
    );
}

#[test]
fn freeze_and_seal_differ_and_are_observable() {
    assert_eq!(
        eval("var o={a:1}; Object.freeze(o); print(Object.isFrozen(o), Object.isSealed(o))"),
        "true true\n"
    );
    assert_eq!(
        eval("var o={a:1}; Object.seal(o); print(Object.isFrozen(o), Object.isSealed(o))"),
        "false true\n"
    );
    assert_eq!(
        eval("var o={a:1}; Object.preventExtensions(o); o.b=2; print(o.b)"),
        "undefined\n"
    );
}

#[test]
fn a_frozen_array_refuses_writes() {
    // The write is silent in sloppy mode and a `TypeError` in strict mode, which is
    // the one place an assignment differs by mode.
    assert_eq!(
        eval("var a=[1,2]; Object.freeze(a); a[0]=9; print(a[0])"),
        "1\n"
    );
    assert_eq!(
        eval("'use strict'; var a=[1,2]; Object.freeze(a); try{a[0]=9}catch(e){print(e.name)}"),
        "TypeError\n"
    );
    // `sort` writes every element back, so it throws rather than returning quietly.
    assert_eq!(
        eval("try{Object.freeze([2,1]).sort()}catch(e){print(e.name)}"),
        "TypeError\n"
    );
}

/// Sealing an array fixes its *shape*, not its values.
///
/// `Object.seal` turns off `[[Configurable]]` for every own property; `Object.freeze` turns
/// off `[[Writable]]` as well. An element vector keeps those two attributes as separate
/// flags, and conflating them made `Object.seal([3,1,2]).sort()` a `TypeError` — the
/// reference reorders a sealed array happily and only refuses to change its length or to
/// grow it.
#[test]
fn a_sealed_array_is_still_writable_but_no_longer_resizable() {
    for (source, expected) in [
        ("Object.seal([3,1,2]).sort().join()", "1,2,3"),
        ("var a=Object.seal([1,2,3]); a.reverse(); a.join()", "3,2,1"),
        ("var a=Object.seal([1,2,3]); a.fill(7); a.join()", "7,7,7"),
        // A store into an existing element is a plain `[[Set]]`, which sealing does not
        // affect.
        ("var a=Object.seal([1,2,3]); a[0]=9; a[0]", "9"),
        // …and the attributes really did change: `isSealed` says yes, `isFrozen` no.
        (
            "var a=Object.seal([1,2,3]); [Object.isSealed(a), Object.isFrozen(a)].join()",
            "true,false",
        ),
    ] {
        assert_eq!(value(source), expected, "{source}");
    }
    // Growing is fine too — `length` stays writable — and shrinking is refused because
    // every element is now non-configurable. The reference leaves the array at its old
    // length rather than truncating first, so the assertion covers both.
    assert_eq!(
        value("var a=Object.seal([1,2,3]); a.length=5; a.length"),
        "5"
    );
    assert_eq!(
        eval(
            "'use strict'; var a=Object.seal([1,2,3]); try{a.length=1}catch(e){print(e.name)} print(a.length)"
        ),
        "TypeError\n3\n"
    );
    // Sloppy mode is the same refusal, silently.
    assert_eq!(
        eval("var a=Object.seal([1,2,3]); a.length=1; print(a.length)"),
        "3\n"
    );
    // A *hole* is not an own property, so it is nothing to delete and nothing to keep:
    // `Object.seal(new Array(3))` deletes and shrinks freely. Treating the flag as "every
    // index is undeletable" made `delete a[1]` and `a.length = 2` both throw.
    assert_eq!(
        value("var a=Object.seal(new Array(3)); [delete a[1], a.length=2, a.length].join()"),
        "true,2,2"
    );
}

/// A non-writable element refuses `[[Set]]` whether or not it is configurable.
///
/// §10.1.9.2 step 2 tests `[[Writable]]` alone. Requiring both let a
/// `{writable: false}` descriptor be overwritten by a plain store, and made `sort` — which
/// writes every element back — succeed where the specification throws.
#[test]
fn a_non_writable_element_refuses_a_store_even_when_configurable() {
    assert_eq!(
        eval(
            "var a=[20,10,30]; Object.defineProperty(a,0,{writable:false}); \
             try{a.sort(); print('no throw')}catch(e){print(e.name)} print(a.join())"
        ),
        "TypeError\n20,10,30\n"
    );
    // The sloppy-mode store is silent but equally refused, and the descriptor survives it:
    // it used to be clobbered back to `writable: true` by the write it should have refused.
    assert_eq!(
        value(
            "var a=[1,2]; Object.defineProperty(a,0,{writable:false}); a[0]=9; \
             [a[0], Object.getOwnPropertyDescriptor(a,0).writable].join()"
        ),
        "1,false"
    );
}

/// A store into an element that `defineProperty` moved into the property table has to
/// update the *table* as well as the vector.
///
/// The entry shadows the vector on every read once it exists, so writing only the vector
/// left the two disagreeing: `a[0] = 99` read back 99 while
/// `getOwnPropertyDescriptor(a, "0").value` still said 10. Spread over a table and a
/// vector, "the element" has to be updated in both places.
#[test]
fn an_element_with_its_own_descriptor_stays_in_step_with_the_vector() {
    assert_eq!(
        value(
            "var a=[1,2,3]; Object.defineProperty(a,0,{value:10,enumerable:false}); a[0]=99; \
             [a[0], Object.getOwnPropertyDescriptor(a,0).value].join()"
        ),
        "99,99"
    );
    // `sort` reaches the same store through `array_store`, so it takes the same path.
    assert_eq!(
        value(
            "var a=[3,1,2]; Object.defineProperty(a,0,{enumerable:false}); a.sort(); \
             [a.join(), Object.getOwnPropertyDescriptor(a,0).value].join('|')"
        ),
        "1,2,3|1"
    );
}

/// A shrinking `length` stops at the **highest** non-configurable element.
///
/// `ArraySetLength` walks *down* from the old length, so the first element it cannot delete
/// is the last one in the range; the new length is that index plus one. Using the *lowest*
/// blocker truncated to `lowest + 1`, which dropped elements that did not have to go:
/// `[0,1,2]` with fixed indices 1 and 2 ended at length 2 instead of 3.
#[test]
fn a_shrinking_length_stops_at_the_highest_element_it_cannot_delete() {
    assert_eq!(
        value(
            "var a=[1,2,3]; Object.defineProperty(a,1,{configurable:false}); \
             Object.defineProperty(a,2,{configurable:false}); a.length=0; \
             [a.length, Object.keys(a).join()].join('|')"
        ),
        "3|0,1,2"
    );
    // One blocker, in strict mode: the assignment throws *and* the array keeps its length —
    // the reference does not truncate what it refused to delete.
    assert_eq!(
        eval(
            "'use strict'; var a=[1,2,3]; Object.defineProperty(a,2,{configurable:false}); \
             try{a.length=0}catch(e){print(e.name)} print(a.length)"
        ),
        "TypeError\n3\n"
    );
}

/// `Array.from` and `Array.prototype.concat` read their source in a specified order.
///
/// Both used to gather the elements into a `Vec` first and only then do the observable
/// work. Four separate cases depend on the interleaving:
///
/// * `Array.from` constructs the result *between* reading `length` and reading the first
///   element (§23.1.2.1 step 6.b), so a source whose getters log sees `lC0` and not `l0C`;
/// * `concat` writes each element as it reaches it (§23.1.3.2 step 5.c), so a species trap
///   that deletes a source element mid-copy must see the deletion;
/// * `concat` still advances the destination index for a **hole** (step 5.c.iv), so a
///   spreadable with `length: 6` and three elements produces six slots;
/// * a string read as an array-like goes one **code unit** at a time (§10.4.3).
#[test]
fn from_and_concat_read_their_source_in_the_specified_order() {
    // `lC0`: length getter, then the constructor, then the element getters.
    assert_eq!(
        value(
            "var log=''; function C(){log+='C'} \
             var a={get length(){log+='l'; return 1}, get 0(){log+='0'; return 'q'}}; \
             try{Array.from.call(C, a, function(){throw 1})}catch(e){} log"
        ),
        "lC0"
    );
    // A string with `@@iterator` removed is an array-like of code units, so a surrogate
    // pair becomes two lone surrogates.
    assert_eq!(
        value(
            "var saved=String.prototype[Symbol.iterator]; \
             delete String.prototype[Symbol.iterator]; \
             var a=Array.from('\\uD834\\uDD1E'); \
             String.prototype[Symbol.iterator]=saved; \
             [a.length, a[0].charCodeAt(0).toString(16), a[1].charCodeAt(0).toString(16)].join()"
        ),
        "2,d834,dd1e"
    );
    // `ToLength` saturates at 2^53-1 and `ArrayCreate` then refuses it. Capping to the
    // engine's own write bound answered a truncated array instead.
    assert_eq!(
        throws("Array.from({length: Infinity})")
            .split(':')
            .next()
            .unwrap(),
        "RangeError"
    );
    // A hole advances the destination index rather than being skipped.
    assert_eq!(
        value(
            "var a=(function(x,y,z){return arguments})(1,2,3); \
             a[Symbol.isConcatSpreadable]=true; Object.defineProperty(a,'length',{value:6}); \
             var r=[].concat(a); [r.length, 3 in r, r.join()].join('|')"
        ),
        "6|false|1,2,3,,,"
    );
    // `concat` writes as it goes, so a species `defineProperty` trap that deletes a source
    // element is visible to the rest of the copy.
    assert_eq!(
        value(
            "var a=[1,2,3]; \
             a.constructor={[Symbol.species]: function(){ \
               return new Proxy([], {defineProperty: function(t,k,v){ \
                 if(String(k)==='0') delete a[1]; return Reflect.defineProperty(t,k,v) }}) }}; \
             var r=a.concat(); [r.length, 0 in r, 1 in r, 2 in r].join()"
        ),
        "3,true,false,true"
    );
}

/// A write into a **hole** consults the prototype chain, a write over an element does not.
///
/// `Set(O, P, V)` only walks the chain when `O` has no own property at `P`. `shift` moving
/// element 1 into a hole at index 0 must therefore reach a setter on `Array.prototype[0]`,
/// while `[1,2].reverse()` writing over existing elements must not. A direct element-vector
/// store shadowed the setter, and the fix must not cost the dense `fill` path its speed, so
/// the chain walk is answered once per call rather than once per element.
#[test]
fn a_store_into_a_hole_reaches_a_setter_on_the_prototype_chain() {
    assert_eq!(
        value(
            // `got` must not be an array: `Array.prototype[0]`'s setter is on the chain of
            // every array, so appending to an array from inside it would recurse.
            "var got={n:0,v:null}; \
             Object.defineProperty(Array.prototype, '0', {configurable:true, \
               set:function(v){ got.n++; got.v=v }}); \
             var a=[/*hole*/,'shift']; a.shift(); \
             delete Array.prototype[0]; \
             [got.n, got.v, 0 in a, a.length].join('|')"
        ),
        "1|shift|false|1"
    );
    // Over an existing element the setter is not consulted at all.
    assert_eq!(
        value(
            "var called=false; \
             Object.defineProperty(Array.prototype, '0', {configurable:true, \
               set:function(){ called=true }}); \
             var a=[1,2]; a.reverse(); \
             delete Array.prototype[0]; \
             [called, a.join()].join('|')"
        ),
        "false|2,1"
    );
}

/// A builtin's own loop still has to reach a setter that refuses the first write.
///
/// `fill.call({length: Infinity, set 0(v) { throw 'invoked' }}, 1)` must throw `"invoked"`,
/// not a `RangeError` about the range: the engine's work bound is a resource guard, and
/// checking it up front answered before the user's code ever ran.
#[test]
fn a_fill_work_bound_does_not_preempt_the_first_setter() {
    // The throw is a *string*, so what surfaces is that string rather than an error name.
    assert!(
        throws(
            "Array.prototype.fill.call({length: Infinity, \
             set 0(v) { throw 'invoked' }}, 1)"
        )
        .contains("invoked")
    );
}

/// The boundaries of the `put_array_el` fast path.
///
/// The fast path is one store instead of `propkey` (integer → string → parsed back) plus
/// a generic property write. Every test here is a store it must *refuse*, because the
/// answer depends on something only the slow path may look at — and refusing after the
/// operands are popped is how a stack got emptied silently.
#[test]
fn an_array_element_store_is_fast_but_not_too_fast() {
    // A hole filled in the dense prefix: fast, and `length` must not move.
    assert_eq!(
        eval("var a=new Array(3); a[1]='m'; print(a.length, a[1])"),
        "3 m
"
    );
    // Filling from the front is the shape the fast path exists for.
    assert_eq!(
        eval("var a=new Array(4); for(var i=0;i<4;i++)a[i]=i; print(a)"),
        "[ 0, 1, 2, 3 ]
"
    );
    // Past the length grows the array, which the fast path leaves to the slow path.
    assert_eq!(
        eval("var a=[]; a[5]=1; print(a.length, a)"),
        "6 [ 5: 1 ]
"
    );
    // A non-integer key is a property, not an element.
    assert_eq!(
        eval("var a=[]; a['x']=1; print(a.length, a.x)"),
        "0 1
"
    );

    // `preventExtensions` and `seal` both make a growing store a strict-mode `TypeError`.
    // The fast path must not swallow that: reporting `false` after popping the operands
    // left the slow path with an empty stack and no exception at all.
    assert_eq!(
        eval(
            "'use strict'; var b=[1,,3]; Object.preventExtensions(b); try{b[3]=9}catch(e){print(e.name)} print(b.length)"
        ),
        "TypeError\n3\n"
    );
    assert_eq!(
        eval(
            "'use strict'; var s=[1,,3]; Object.seal(s); try{s[5]=1}catch(e){print(e.name)} print(s.length)"
        ),
        "TypeError\n3\n"
    );
    // A typed array's elements are a window onto a buffer, not an element vector.
    assert_eq!(
        eval("var u=new Uint8Array(2); u[5]=1; print(u[5], u.length)"),
        "undefined 2
"
    );
}

/// `x++` on a loop counter, in every shape the fused arm has to handle or refuse.
///
/// The arm reads the slot in place and overwrites it in place — one borrow instead of
/// `get_loc` plus `put_loc`'s two, which was 32% of an empty `for (j = 0; j < n; j++)`.
/// It only does that for an *uncaptured* slot, so the cases below are the ones that have
/// to keep working: a captured counter goes back to the slow path, and a float or an
/// `i32` overflow leaves `Int` entirely.
#[test]
fn a_fused_increment_keeps_every_case_the_slow_path_handles() {
    // A captured counter: the closure must see the increments.
    assert_eq!(
        eval(
            "function o(){var i=0;var f=function(){return i};for(i=0;i<5;i++){}return [i,f()]} print(o())"
        ),
        "[ 5, 5 ]\n"
    );
    assert_eq!(
        eval(
            "function g(){var n=0;var get=function(){return n};for(var k=0;k<10;k++){n++}return [n,get()]} print(g())"
        ),
        "[ 10, 10 ]\n"
    );
    // `2147483647 + 1` leaves `Int` for `Float`, which is the arm's other branch.
    assert_eq!(
        eval("function b(){var x=2147483646;for(var k=0;k<3;k++){x++}return x} print(b())"),
        "2147483649\n"
    );
    // A float counter is not an `Int`, so the arm refuses and the slow path adds 1.0.
    assert_eq!(
        eval("var t=0.5; for(var k=0;k<3;k++){t++} print(t)"),
        "3.5\n"
    );
    // A string counter is `ToNumber` + `toString`, not `+ 1`.
    assert_eq!(
        eval("var s='1'; for(var k=0;k<2;k++){s++} print(typeof s, s)"),
        "number 3\n"
    );
}

/// The atom table is turned into property keys once, when the code is compiled.
///
/// `get_field x` needs `x` as a `PropertyKey`. Building it per read ran
/// `Wtf8::from_rc_str`, which allocates a fresh `Rc<[u8]>` and copies the bytes — a
/// `malloc` on every property read, 5.3% of `property:monomorphic`. The keys now live
/// beside the decoded instructions, so a read clones an `Rc` instead.
///
/// These are the cases that share that path and must keep their answers: plain fields,
/// integer atoms (a canonical index is *not* a string in the atom table), a key with an
/// unpaired surrogate, a prototype lookup, and the two ways a cached answer goes stale.
#[test]
fn an_atom_becomes_the_same_property_key_every_time() {
    assert_eq!(eval("var o={x:1,y:2}; print(o.x, o.y)"), "1 2\n");
    // `Atom::Index` holds the number, so its key has to be the decimal string.
    assert_eq!(
        eval("var n={}; n[0]='zero'; n[7]='seven'; print(n[0], n[7])"),
        "zero seven\n"
    );
    // A key with an unpaired surrogate is one property, not two that collide.
    assert_eq!(
        eval("var s={}; s['\\uD800']=1; print(s['\\uD800'], Object.keys(s).length)"),
        "1 1\n"
    );
    assert_eq!(
        eval("function P(){} P.prototype.z=9; print(new P().z)"),
        "9\n"
    );
    // Writing a property the cache already saw must not serve the old value.
    assert_eq!(eval("var c={v:1}; print(c.v); c.v=5; print(c.v)"), "1\n5\n");
    // Nor must adding one.
    assert_eq!(
        eval("var d={v:1}; print(d.v); d.w=2; print(d.v, d.w)"),
        "1\n1 2\n"
    );
}

/// `arguments` and `...rest` after the passed-value copy stopped being unconditional.
///
/// A frame used to copy every passed value into a second buffer, on every call, so that
/// `arguments` could see the ones `truncate` drops from the parameter slots. Now it
/// copies only when more were passed than the function declares — the rest of the time
/// `arguments` is a slice of the parameter slots. Everything below is a case where the
/// two buffers used to differ, or where the count matters rather than the values.
#[test]
fn arguments_sees_exactly_what_the_caller_passed() {
    // More than declared, fewer than declared, and none: the three counts.
    assert_eq!(
        eval("function a(){return arguments.length} print(a(1,2,3), a(), a(undefined))"),
        "3 0 1\n"
    );
    // A declared parameter does not fill `arguments` in.
    assert_eq!(
        eval("function b(x){return [arguments.length, x]} print(b(1), b(1,2,3), b())"),
        "[ 1, 1 ] [ 3, 1 ] [ 0, undefined ]\n"
    );
    // `...rest` slices from the passed values, not from the parameter slots.
    assert_eq!(
        eval("function c(...r){return r} print(c(1,2,3), c(), c(undefined))"),
        "[ 1, 2, 3 ] [  ] [ undefined ]\n"
    );
    // Indexing past the declared parameters.
    assert_eq!(
        eval("function d(x,y){return arguments[1]} print(d(1,2,3), d(1))"),
        "2 undefined\n"
    );
    // An extra argument that happens to equal the first: `arguments[0]` must be the
    // parameter's value, and both must still be the *same* value after a write.
    assert_eq!(
        eval("function e(x){return [x, arguments[0]]} print(e(9), e(9,8))"),
        "[ 9, 9 ] [ 9, 9 ]\n"
    );
}

// ---------------------------------------------------------------------------
// Array
// ---------------------------------------------------------------------------

#[test]
fn array_length_is_derived_and_holes_are_real() {
    assert_eq!(
        eval("var a=[1,2,3]; a.length=2; print(a, a.length)"),
        "[ 1, 2 ] 2\n"
    );
    // Growing leaves holes, which `forEach` skips and the printer reports.
    assert_eq!(eval("var a=[1]; a[3]=4; print(a)"), "[ 0: 1, 3: 4 ]\n");
    assert_eq!(
        eval("var n=0; [1,,3].forEach(function(){n++}); print(n)"),
        "2\n"
    );
    assert_eq!(eval("print([1,,3].length, [1,,3][1])"), "3 undefined\n");
}

#[test]
fn array_sort_defaults_to_string_order() {
    // The surprising part of the spec: without a comparator, elements compare as
    // strings, so `10` sorts before `9`.
    assert_eq!(eval("print([10,9,1].sort())"), "[ 1, 10, 9 ]\n");
    assert_eq!(
        eval("print([10,9,1].sort(function(a,b){return a-b}))"),
        "[ 1, 9, 10 ]\n"
    );
}

#[test]
fn array_iteration_methods_pass_the_receiver() {
    assert_eq!(
        eval("print([1,2,3].map(function(x){return x*2}))"),
        "[ 2, 4, 6 ]\n"
    );
    assert_eq!(
        eval("print([1,2,3].filter(function(x){return x>1}))"),
        "[ 2, 3 ]\n"
    );
    assert_eq!(
        eval("print([1,2,3].reduce(function(a,b){return a+b}))"),
        "6\n"
    );
    assert_eq!(
        eval("print([1,2,3].reduce(function(a,b){return a+b}, 10))"),
        "16\n"
    );
}

#[test]
fn an_array_method_works_on_any_array_like() {
    // The methods are generic in the spec, including a string receiver — whose
    // indices are read-only, which is why the mutating ones throw.
    assert_eq!(
        eval(r#"print(Array.prototype.join.call("abc"))"#),
        "a,b,c\n"
    );
    assert_eq!(
        eval(r#"print(Array.prototype.slice.call("abc",1))"#),
        "[ \"b\", \"c\" ]\n"
    );
    assert_eq!(
        eval(r#"try{Array.prototype.sort.call("aa")}catch(e){print(e.name)}"#),
        "TypeError\n"
    );
}

#[test]
fn array_iterators_are_lazy() {
    // A huge `length` must not be materialised: the loop only takes six steps.
    assert_eq!(
        eval(
            "var n=0; for (var k of Array.prototype.keys.call({length: 2**32+1})) { if (++n>5) break } print(n)"
        ),
        "6\n"
    );
    assert_eq!(eval("for (var x of [10,20].values()) print(x)"), "10\n20\n");
    assert_eq!(
        eval(r#"for (var e of ["a"].entries()) print(e)"#),
        "[ 0, \"a\" ]\n"
    );
}

// ---------------------------------------------------------------------------
// String
// ---------------------------------------------------------------------------

#[test]
fn string_index_family_treats_negatives_as_absent() {
    assert_eq!(
        eval(r#"print("a".charAt(-1) === "", "abc".charAt(1))"#),
        "true b\n"
    );
    assert_eq!(
        eval(r#"print("abc".charCodeAt(-1), "abc".charCodeAt(9))"#),
        "NaN NaN\n"
    );
    assert_eq!(eval(r#"print("abc".codePointAt(-1))"#), "undefined\n");
    // `indexOf` clamps a negative start to zero instead of counting from the end.
    assert_eq!(
        eval(r#"print("aaa".indexOf("a",-1), "aaa".lastIndexOf("a",-Infinity))"#),
        "0 0\n"
    );
}

#[test]
fn string_slicing_family_disagrees_on_negatives() {
    assert_eq!(eval(r#"print("abcdef".slice(-2))"#), "ef\n");
    assert_eq!(eval(r#"print("abcdef".substring(-2))"#), "abcdef\n");
    assert_eq!(eval(r#"print("abcdef".substr(-2))"#), "ef\n");
    // `substring` swaps its arguments; `slice` does not.
    assert_eq!(
        eval(r#"print("abcdef".substring(4,1), "abcdef".slice(4,1))"#),
        "bcd \n"
    );
}

#[test]
fn strings_count_utf16_code_units() {
    assert_eq!(eval(r#"print("😀".length)"#), "2\n");
    // A surrogate pair written as two escapes is the same string as the character.
    assert_eq!(eval(r#"print("\ud83d\ude00" === "😀")"#), "true\n");
    assert_eq!(
        eval(r#"print("\u{dbff}\u{dfff}" === "\u{10ffff}")"#),
        "true\n"
    );
    assert_eq!(
        eval(r#"print("😀".codePointAt(0), "😀".charCodeAt(0))"#),
        "128512 55357\n"
    );
}

#[test]
fn string_search_and_case() {
    assert_eq!(
        eval(r#"print("AbC".toLowerCase(), "abc".toUpperCase())"#),
        "abc ABC\n"
    );
    assert_eq!(eval(r#"print(" a ".trim() === "a")"#), "true\n");
    assert_eq!(
        eval(r#"print("ab".repeat(3), "5".padStart(3,"0"))"#),
        "ababab 005\n"
    );
    assert_eq!(eval(r#"print("a,b".split(","))"#), "[ \"a\", \"b\" ]\n");
    assert_eq!(eval(r#"print("abc".replace("b","X"))"#), "aXc\n");
}

// ---------------------------------------------------------------------------
// Number and Math
// ---------------------------------------------------------------------------

#[test]
fn number_formatting_rounds_halves_away_from_zero() {
    // Rust's formatter rounds halves to even, so these would be `2e+1` and `1.12`.
    assert_eq!(
        eval("print((25).toExponential(0), (-25).toExponential(0))"),
        "3e+1 -3e+1\n"
    );
    assert_eq!(
        eval("print((1.125).toFixed(2), (0.5).toFixed(0))"),
        "1.13 1\n"
    );
    assert_eq!(
        eval("print((25).toPrecision(1), (25).toPrecision(2))"),
        "3e+1 25\n"
    );
}

#[test]
fn number_to_string_in_other_radixes() {
    assert_eq!(
        eval("print((255).toString(16), (0.5).toString(2))"),
        "ff 0.1\n"
    );
    assert_eq!(eval("print((-255).toString(16))"), "-ff\n");
}

#[test]
fn number_to_string_radix_is_the_shortest_that_reads_back() {
    // Taken from the reference. Each of these is one digit short or one digit
    // misrounded by any conversion that decides "close enough" in floating point:
    // the error of the multiply-and-subtract loop compounds before the remainder
    // drops under half an ulp.
    assert_eq!(eval("print((1.3).toString(7))"), "1.2046204620462046205\n");
    assert_eq!(eval("print((1.3).toString(35))"), "1.ahhhhhhhhhm\n");
    assert_eq!(
        eval("print((1 - 2**-53).toString(12))"),
        "0.bbbbbbbbbbbbbba\n"
    );
    // Rounding up to `radix^digits` carries into an extra digit, which has to move the
    // radix point rather than print a trailing zero: `1/3` in radix 3 is `0.1`.
    assert_eq!(eval("print((1/3).toString(3))"), "0.1\n");
    // The smallest subnormal is exactly `2^-1074`; its magnitude underflows to zero
    // when rebuilt as `mantissa * 2^exponent`, which used to send the digit count
    // search off the end of the integer range.
    assert_eq!(eval("print((5e-324).toString(16).length)"), "271\n");
}

#[test]
fn math_round_and_sign_keep_negative_zero() {
    assert_eq!(eval("print(Math.round(-0.5), Math.round(0.5))"), "-0 1\n");
    assert_eq!(eval("print(1/Math.round(-0.4))"), "-Infinity\n");
    assert_eq!(eval("print(Math.min(0,-0), Math.max(0,-0))"), "-0 0\n");
    assert_eq!(eval("print(Math.min(1,NaN), Math.max(1,NaN))"), "NaN NaN\n");
    assert_eq!(
        eval("print(Math.floor(-0.5), Math.ceil(-0.5), Math.trunc(-0.5))"),
        "-1 -0 -0\n"
    );
}

#[test]
fn math_sum_precise_rounds_once() {
    // A compensated accumulator still rounds `1 + 2^-53` back to `1`; only an exact
    // sum rounded once produces the extra ulp.
    assert_eq!(
        eval("print(Math.sumPrecise([1, Number.EPSILON/2, Number.MIN_VALUE]))"),
        "1.0000000000000002\n"
    );
    assert_eq!(
        eval("print(Math.sumPrecise([]), Math.sumPrecise([0.1,0.2]))"),
        "-0 0.30000000000000004\n"
    );
}

#[test]
fn parse_int_stops_at_the_first_invalid_digit() {
    assert_eq!(
        eval("print(parseInt('12px'), parseInt('0x10'), parseInt('  42  '))"),
        "12 16 42\n"
    );
    assert_eq!(
        eval("print(parseInt('11',2), parseInt('z'), parseInt('10',1))"),
        "3 NaN NaN\n"
    );
    assert_eq!(
        eval("print(parseFloat('1.5x'), parseFloat('x'))"),
        "1.5 NaN\n"
    );
}

// ---------------------------------------------------------------------------
// JSON
// ---------------------------------------------------------------------------

#[test]
fn json_stringify_matches_the_reference_text() {
    assert_eq!(
        eval("print(JSON.stringify({a:1}))"),
        r#"{"a":1}"#.to_string() + "\n"
    );
    assert_eq!(eval("print(JSON.stringify([1,2]))"), "[1,2]\n");
    // A hole or `undefined` in an array becomes `null`; in an object it is omitted.
    assert_eq!(
        eval("print(JSON.stringify([undefined,null]))"),
        "[null,null]\n"
    );
    assert_eq!(
        eval("print(JSON.stringify({a:undefined,b:1}))"),
        r#"{"b":1}"#.to_string() + "\n"
    );
    assert_eq!(eval("print(JSON.stringify(undefined))"), "undefined\n");
    // `NaN` and the infinities serialise as `null`.
    assert_eq!(
        eval("print(JSON.stringify([NaN,Infinity]))"),
        "[null,null]\n"
    );
}

#[test]
fn json_stringify_indents_with_the_given_string() {
    assert_eq!(
        eval("print(JSON.stringify({a:1,b:[2]}, null, 2))"),
        "{\n  \"a\": 1,\n  \"b\": [\n    2\n  ]\n}\n"
    );
}

#[test]
fn json_parse_round_trips_and_rejects_garbage() {
    assert_eq!(eval(r#"print(JSON.parse('{"a":[1,2]}').a[1])"#), "2\n");
    assert_eq!(eval(r#"print(JSON.parse('"x"'))"#), "x\n");
    assert!(throws(r#"JSON.parse('{')"#).contains("SyntaxError"));
}

#[test]
fn json_stringify_honours_the_replacer() {
    // The array form filters by key, and only for strings and numbers.
    assert_eq!(
        eval(r#"print(JSON.stringify({a:1,b:2}, ["a"]))"#),
        r#"{"a":1}"#.to_string() + "\n"
    );
    // A nested object only keeps keys that are in the list too.
    assert_eq!(
        eval(r#"print(JSON.stringify({a:{b:1,c:2}}, ["a","b"]))"#),
        r#"{"a":{"b":1}}"#.to_string() + "\n"
    );
    // The function form may drop a key by answering `undefined`.
    assert_eq!(
        eval("print(JSON.stringify({a:1,b:2}, function(k,v){return k==='b'?undefined:v}))"),
        r#"{"a":1}"#.to_string() + "\n"
    );
    // Its `this` is the holder, so a sibling is readable.
    assert_eq!(
        eval("print(JSON.stringify({a:1}, function(k,v){return k===''?v:this.a}))"),
        r#"{"a":1}"#.to_string() + "\n"
    );
}

#[test]
fn json_parse_honours_the_reviver() {
    assert_eq!(
        eval("print(JSON.parse('{\"a\":1}', function(k,v){return typeof v==='number'?v*2:v}).a)"),
        "2\n"
    );
    // Answering `undefined` deletes the property.
    assert_eq!(
        eval(
            "print(JSON.stringify(JSON.parse('{\"a\":1,\"b\":2}', \
             function(k,v){return k==='a'?undefined:v})))"
        ),
        r#"{"b":2}"#.to_string() + "\n"
    );
}

#[test]
fn json_rejects_a_raw_control_character_in_a_string() {
    // The grammar requires the escape form; a literal tab is not valid JSON. The source
    // passed to `eval` here has a real backslash-t inside the JSON text, which the *JSON*
    // parser then evaluates -- so the first call has a raw tab and the second an escape.
    assert!(throws("JSON.parse('\"a\tb\"')").contains("SyntaxError"));
    // The escaped form decodes to three characters: `a`, the tab, `b`.
    assert_eq!(eval("print(JSON.parse('\"a\\\\tb\"').length)"), "3\n");
}

#[test]
fn sort_keeps_holes_at_the_end() {
    // A hole is not `undefined`: it sorts after every present element, and the comparator
    // is never called for it.
    assert_eq!(
        eval("var x=new Array(2); x[1]=1; x.sort(function(a,b){return a-b}); print(0 in x, x[0])"),
        "true 1\n"
    );
    assert_eq!(
        eval("var y=[3,,1]; y.sort(); print(JSON.stringify(y), 2 in y)"),
        "[1,3,null] false\n"
    );
}

// ---------------------------------------------------------------------------
// Function and Reflect
// ---------------------------------------------------------------------------

#[test]
fn bind_carries_this_and_leading_arguments() {
    assert_eq!(
        eval("function f(a,b){return [this,a,b]} var g=f.bind(1,2); print(g(3).join(','))"),
        "1,2,3\n"
    );
    assert_eq!(
        eval("function f(a,b){return a+b} print(f.bind(null,1)(2))"),
        "3\n"
    );
    assert_eq!(
        eval("function f(a,b){} print(f.bind(null,1).length)"),
        "1\n"
    );
    assert_eq!(eval("function f(){} print(f.bind(null).name)"), "bound f\n");
    assert_eq!(
        eval("print(typeof (function(){}).bind(null))"),
        "function\n"
    );
}

#[test]
fn apply_and_call_differ_on_their_argument_list() {
    // `Function.prototype.apply` accepts `undefined` as an empty list;
    // `Reflect.apply` requires one.
    assert_eq!(
        eval("print((function(){return 1}).apply(null, undefined))"),
        "1\n"
    );
    assert_eq!(
        eval("try{Reflect.apply(function(){return 1}, null, undefined)}catch(e){print(e.name)}"),
        "TypeError\n"
    );
    assert_eq!(
        eval("print((function(a,b){return a+b}).call(null,1,2))"),
        "3\n"
    );
}

#[test]
fn sloppy_mode_boxes_a_primitive_receiver() {
    assert_eq!(
        eval("function f(){return typeof this} print(f.call(1))"),
        "object\n"
    );
    assert_eq!(
        eval("'use strict'; function f(){return typeof this} print(f.call(1))"),
        "number\n"
    );
}

// ---------------------------------------------------------------------------
// Builtins as a whole
// ---------------------------------------------------------------------------

#[test]
fn arguments_reports_what_was_passed() {
    assert_eq!(
        eval("function f(){return arguments.length} print(f(1,2,3), f())"),
        "3 0\n"
    );
    // A declared parameter count does not change what `arguments` holds.
    assert_eq!(
        eval("function f(a){return arguments.length} print(f(1,2))"),
        "2\n"
    );
    assert_eq!(
        eval("function f(){return arguments[1]} print(f(7,8))"),
        "8\n"
    );
}

#[test]
fn method_names_are_not_enumerable() {
    // Otherwise `for (k in [])` would list a hundred built-ins and `JSON.stringify`
    // would serialise them.
    assert_eq!(eval("var n=0; for (var k in []) n++; print(n)"), "0\n");
    assert_eq!(eval("var n=0; for (var k in {a:1}) n++; print(n)"), "1\n");
}

#[test]
fn a_script_can_use_the_whole_library_together() {
    let source = r#"
        var data = [{n: "a", v: 3}, {n: "b", v: 1}, {n: "c", v: 2}];
        var sorted = data.slice().sort(function (x, y) { return x.v - y.v });
        var names = sorted.map(function (o) { return o.n });
        print(names.join("-"));
        print(JSON.stringify(sorted.map(function (o) { return o.v })));
        print(Math.max.apply(null, sorted.map(function (o) { return o.v })));
    "#;
    assert_eq!(eval(source), "b-c-a\n[1,2,3]\n3\n");
}

#[test]
fn an_uncaught_error_names_its_class() {
    assert_eq!(
        eval("try{null.x}catch(e){print(e instanceof TypeError, e.name)}"),
        "true TypeError\n"
    );
    assert_eq!(
        eval("try{throw new RangeError('bad')}catch(e){print(e.name, e.message)}"),
        "RangeError bad\n"
    );
    assert_eq!(
        value("try{null.x}catch(e){e.toString()}"),
        "TypeError: cannot read property 'x' of null"
    );
}

// ---------------------------------------------------------------------------
// Language semantics that the builtins exposed
// ---------------------------------------------------------------------------

#[test]
fn block_scoped_bindings_do_not_leak_or_shadow() {
    // A `let` belongs to its block. Regressing this made `{ let x }` shadow the
    // outer `x` for the rest of the function, which is worse than not supporting
    // blocks at all: the program kept running with the wrong answer.
    assert_eq!(eval("var x=1; { let x=2; } print(x)"), "1\n");
    assert_eq!(eval("{ let y=2; } print(typeof y)"), "undefined\n");
    assert_eq!(eval("let z=1; { let z=2; } print(z)"), "1\n");
    assert_eq!(
        eval("for (let i=0;i<1;i++){} print(typeof i)"),
        "undefined\n"
    );
    assert_eq!(
        eval("{ let s=1; { let s=2; print(s) } print(s) }"),
        "2\n1\n"
    );
    // …and an inner block still sees the outer binding shadowed by its own.
    assert_eq!(eval("var x=1; { let x=2; print(x) } print(x)"), "2\n1\n");
    assert_eq!(
        eval("function f(){ { let a=1 } return typeof a } print(f())"),
        "undefined\n"
    );
}

#[test]
fn const_is_read_only_after_initialisation() {
    assert_eq!(
        eval("try{ const c=1; c=2 }catch(e){print(e.name, e.message)}"),
        "TypeError 'c' is read-only\n"
    );
    // A closure writing it is caught too, which needs the realm to remember the
    // declaration: the closure's own entry does not carry the `const` flag.
    assert_eq!(
        eval("const c=1; var f=function(){c=2}; try{f()}catch(e){print(e.name)}"),
        "TypeError\n"
    );
    // The initialiser itself must go through, and so must mutating the value.
    assert_eq!(eval("const o={}; o.x=1; print(o.x)"), "1\n");
}

#[test]
fn var_globals_are_properties_of_the_global_object() {
    // The observable half of the split between `var` (on the global object) and
    // `let` (in the global lexical environment, invisible there).
    assert_eq!(eval("var v=1; print(globalThis.v)"), "1\n");
    assert_eq!(eval("var v=1; globalThis.v=3; print(v)"), "3\n");
    assert_eq!(
        eval("let n=2; print(globalThis.n, 'n' in globalThis)"),
        "undefined false\n"
    );
    // Writable and enumerable, but not configurable.
    assert_eq!(eval("var v=1; print(delete globalThis.v, v)"), "false 1\n");
    // Hoisted: it exists, holding `undefined`, before its initialiser runs.
    assert_eq!(eval("print(v); var v=1"), "undefined\n");
    assert_eq!(
        eval("function f(){} print(typeof globalThis.f)"),
        "function\n"
    );
    // An implicit global is the one that *is* configurable.
    assert_eq!(eval("x=1; print(x, delete globalThis.x)"), "1 true\n");
}

#[test]
fn delete_removes_properties_and_leaves_holes() {
    assert_eq!(
        eval("var o={a:1}; print(delete o.a, o.a)"),
        "true undefined\n"
    );
    // An array index becomes a hole: the length stays and `in` starts answering false.
    assert_eq!(
        eval("var a=[1,2,3]; delete a[1]; print(a.length, 1 in a, a[1])"),
        "3 false undefined\n"
    );
    // A non-configurable property refuses and says so.
    assert_eq!(
        eval("var o={}; Object.defineProperty(o,'x',{value:1}); print(delete o.x)"),
        "false\n"
    );
    // Deleting a binding always fails; nothing to do at run time.
    assert_eq!(
        eval("function f(x){return delete x} print(f(1))"),
        "false\n"
    );
}

#[test]
fn loose_equality_converts_objects_but_not_object_to_object() {
    assert_eq!(
        eval("print([]=='', [1]=='1', [1,2]=='1,2')"),
        "true true true\n"
    );
    assert_eq!(
        eval("var a={},b={}; print(a===b, a==b, a==a)"),
        "false false true\n"
    );
    assert_eq!(
        eval("print(null==undefined, null===undefined)"),
        "true false\n"
    );
    assert_eq!(eval("print([0]==false, '0'==false)"), "true true\n");
}

#[test]
fn unsigned_shift_produces_a_non_negative_number() {
    // `>>>` is the unsigned shift, so its result can exceed `i32::MAX` and must not
    // be squeezed back into a negative int.
    assert_eq!(
        eval("print(1<<31, (1<<31)>>>0)"),
        "-2147483648 2147483648\n"
    );
    assert_eq!(eval("print(-1>>>0, -1>>0)"), "4294967295 -1\n");
    assert_eq!(eval("print(7>>>1, 0xdeadbeef>>>0)"), "3 3735928559\n");
}

#[test]
fn spread_appends_whatever_the_iterable_yields() {
    assert_eq!(eval(r#"print([..."ab"])"#), "[ \"a\", \"b\" ]\n");
    assert_eq!(eval("print([0,...[1,2],3])"), "[ 0, 1, 2, 3 ]\n");
    assert_eq!(eval("print([...[]].length)"), "0\n");
    // A hole is yielded as `undefined`, so the spread fills it in for real.
    assert_eq!(eval("print([...[1,,3]])"), "[ 1, undefined, 3 ]\n");
}

#[test]
fn named_function_expressions_bind_their_own_name() {
    assert_eq!(
        eval("var f=function g(){return typeof g}; print(f(), typeof g)"),
        "function undefined\n"
    );
    // Recursion through the self-binding works even when the outer name is rebound.
    assert_eq!(
        eval("print((function f(n){return n<2?1:n*f(n-1)})(5))"),
        "120\n"
    );
    assert_eq!(
        eval("var f=function g(){return g===f}; print(f())"),
        "true\n"
    );
}

#[test]
fn array_constructor_validates_its_length_argument() {
    assert_eq!(
        eval("try{new Array(-1)}catch(e){print(e.name)}"),
        "RangeError\n"
    );
    assert_eq!(
        eval("try{new Array(1.5)}catch(e){print(e.name)}"),
        "RangeError\n"
    );
    assert_eq!(eval("print(Array(3).length, Array(3,4).length)"), "3 2\n");
    assert_eq!(eval("print(2 in new Array(3))"), "false\n");
}

#[test]
fn string_conversion_runs_to_primitive() {
    assert_eq!(
        eval(r#"print(String({toString:function(){return "T"}}))"#),
        "T\n"
    );
    assert_eq!(eval(r#"print(String(new Error("m")))"#), "Error: m\n");
}

#[test]
fn a_for_let_loop_binds_freshly_each_iteration() {
    // `let` in a `for` head creates a new binding per iteration, so a closure made in
    // the body captures that iteration's value. Sharing one binding — which is what
    // happens with `var` — gives the final value everywhere.
    assert_eq!(
        eval(
            "var a=[];for(let i=0;i<3;i++)a.push(function(){return i});print(a[0](),a[1](),a[2]())"
        ),
        "0 1 2\n"
    );
    assert_eq!(
        eval(
            "var a=[];for(var i=0;i<3;i++)a.push(function(){return i});print(a[0](),a[1](),a[2]())"
        ),
        "3 3 3\n"
    );
    // A block-scoped binding is frozen when its block ends, so a closure made inside
    // keeps the value it had then.
    assert_eq!(
        eval("var f; { let x=1; f=function(){return x} } print(f())"),
        "1\n"
    );
    // A loop variable that no closure captures needs no per-iteration cell at all.
    assert_eq!(eval("var n=0;for(let i=0;i<3;i++)n++;print(n)"), "3\n");
}

// ---------------------------------------------------------------------------
// Date
// ---------------------------------------------------------------------------

#[test]
fn date_parses_both_grammars() {
    // ISO form, then the lenient one the reference also accepts.
    assert_eq!(value("Date.parse('1970-01-01T00:30:00Z')"), "1800000");
    assert_eq!(value("Date.parse('1970-01-01T00:30:00+00:30')"), "0");
    // An explicit zone wins over the local one, whatever this machine's zone is.
    assert_eq!(value("Date.parse('Jan 1 1970 00:30:00 UTC')"), "1800000");
    // Out-of-range fields are not repaired.
    assert_eq!(value("Date.parse('1970-13-01')"), "NaN");
    assert_eq!(value("Date.parse('1970-01-01T24:00:01Z')"), "NaN");
    // The fractional part is truncated to milliseconds, not rounded.
    assert_eq!(
        value("new Date('2020-01-01T01:01:01.9999Z').toISOString()"),
        "2020-01-01T01:01:01.999Z"
    );
}

#[test]
fn date_make_time_keeps_the_specified_operation_order() {
    // test262's fp-evaluation-order case: the products in `MakeTime` may not be
    // fused or reordered, or these two answers change.
    assert_eq!(
        value("Date.UTC(1970, 0, 1, 80063993375, 29, 1, -288230376151711740)"),
        "29312"
    );
    assert_eq!(
        value("Date.UTC(1970, 0, 213503982336, 0, 0, 0, -18446744073709552000)"),
        "34447360"
    );
}

#[test]
fn date_local_and_utc_halves_agree_at_the_epoch() {
    // Whatever this machine's zone is, breaking a time into local fields and putting
    // those fields back through the local-time constructor must return the same
    // instant. This is the round trip the two halves have to agree on.
    assert_eq!(
        eval(
            "var d = new Date(0)\n\
              var e = new Date(d.getFullYear(), d.getMonth(), d.getDate(),\n\
                               d.getHours(), d.getMinutes(), d.getSeconds(),\n\
                               d.getMilliseconds())\n\
              print(e.getTime() === d.getTime())"
        ),
        "true\n"
    );
    // The UTC half is zone-independent.
    assert_eq!(
        value("new Date(0).toISOString()"),
        "1970-01-01T00:00:00.000Z"
    );
}

#[test]
fn date_printing_and_serialisation() {
    assert_eq!(
        value("String(new Date(0).toISOString())"),
        "1970-01-01T00:00:00.000Z"
    );
    // `print` shows a Date as its ISO string, the way the reference's value printer
    // does, and `JSON.stringify` goes through `toJSON`.
    assert_eq!(eval("print(new Date(0))"), "1970-01-01T00:00:00.000Z\n");
    assert_eq!(
        value("JSON.stringify({d: new Date(0)})"),
        "{\"d\":\"1970-01-01T00:00:00.000Z\"}"
    );
    // An invalid Date prints as an object and serialises to `null`, because
    // `toJSON` answers `null` for a non-finite time value.
    assert_eq!(value("new Date(NaN).toJSON()"), "null");
    assert_eq!(value("new Date(NaN).toString()"), "Invalid Date");
    assert_eq!(
        throws("new Date(NaN).toISOString()"),
        "RangeError: Date value is NaN\n    at toISOString (native)\n    \
         at <eval> (<input>:1:26)"
    );
}

#[test]
fn date_is_tagged_and_its_default_hint_is_json_safe() {
    assert_eq!(
        value("Object.prototype.toString.call(new Date(0))"),
        "[object Date]"
    );
    assert_eq!(
        value("Object.prototype.toString.call(new Error('x'))"),
        "[object Error]"
    );
    // The default hint converts a Date to a *string*, so `"" + d` is not the number.
    assert_eq!(
        value("'' + new Date(0).toISOString()"),
        "1970-01-01T00:00:00.000Z"
    );
    assert_eq!(value("typeof ('' + new Date(0))"), "string");
    // A Date method on a non-Date is a TypeError, not a silent coercion.
    assert_eq!(
        throws("Date.prototype.getTime.call({})"),
        "TypeError: not a Date object\n    \
         at getTime (native)\n    at call (native)\n    at <eval> (<input>:1:28)"
    );
}

/// A native frame's name is read from the function **object** when the trace is built.
///
/// It used to be read on every native call and stored in the frame, which cost a
/// `own_property("name")` plus a `String` allocation per `values.push(i)` — worth about
/// 5% of that benchmark for a trace that is almost never built. Reading it late is also
/// what the reference does, and the two differ observably: renaming the function changes
/// the name that later traces report.
#[test]
fn a_native_frame_reports_the_name_it_has_now() {
    assert_eq!(
        throws("[1].map(1)"),
        "TypeError: callback is not a function\n    at map (native)\n    at <eval> (<input>:1:8)"
    );
    // Renaming the shared builtin changes what the trace says, which a name captured at
    // call time could not do.
    assert_eq!(
        throws("Object.defineProperty(Array.prototype.map, 'name', {value: 'zzz'}); [1].map(1)"),
        "TypeError: callback is not a function\n    at zzz (native)\n    at <eval> (<input>:1:76)"
    );
}

// ---------------------------------------------------------------------------
// Spread calls and eval
// ---------------------------------------------------------------------------

#[test]
fn spread_arguments_reach_the_callee() {
    assert_eq!(
        eval("function g(a,b){print(a+b)} var v=[1,2]; g(...v)"),
        "3\n"
    );
    // Mixed forms build one argument array, in order.
    assert_eq!(
        eval("function g(){print([].slice.call(arguments).join())} g(0,...[1,2],3)"),
        "0,1,2,3\n"
    );
    // A method keeps its receiver, which is what `apply` has to carry through.
    assert_eq!(
        eval("var o={n:7,f:function(a){print(this.n+a)}}; o.f(...[1])"),
        "8\n"
    );
    // `new` with spread still constructs and still sets the prototype.
    assert_eq!(
        eval("function C(a,b){this.s=a+b} var c=new C(...[3,4]); print(c.s, c instanceof C)"),
        "7 true\n"
    );
}

#[test]
fn update_expressions_work_on_members_and_elements() {
    // `o.x++` has to read the receiver twice, so it compiles to a `get_field2` /
    // `post_inc` / `perm3` / `put_field` sequence; a prefix one swaps `perm3` for
    // `insert2`. Both forms must write back *and* leave the right result behind.
    assert_eq!(
        eval("var o={x:1}; print(o.x++, o.x, ++o.x, o.x--, o.x)"),
        "1 2 3 3 2\n"
    );
    // A computed element keeps the key alive as well, which is the `perm4` /
    // `insert3` shape.
    assert_eq!(
        eval("var a=[5],i=0; print(a[i]++, a[0], ++a[i], --a[i])"),
        "5 6 7 6\n"
    );
    // The receiver of a deep chain is evaluated once, and only the last link is read
    // with the form that keeps it.
    assert_eq!(
        eval("var o={a:{b:2}}; print(o.a.b++, o.a.b, ++o.a.b)"),
        "2 3 4\n"
    );
}

#[test]
fn eval_sees_the_calling_scope() {
    // `this` and `arguments` come from the callee, not from global scope. Strict
    // mode is needed for `this` to stay the primitive: a sloppy function boxes it.
    assert_eq!(
        eval("'use strict'; function f(b){return eval(b)} print(f.call(1,'this'))"),
        "1\n"
    );
    assert_eq!(
        eval("function f(b){return eval(b)} print(f('arguments.length', 1))"),
        "2\n"
    );
    // A local of the calling function is readable *and* writable.
    assert_eq!(
        eval("function f(){var x=1,y=2; eval('x = x + y'); return x} print(f())"),
        "3\n"
    );
    // The scope chain is followed outwards, not just the immediate caller.
    assert_eq!(
        eval(
            "function inner(){return eval('a')}\n\
              function outer(){var a=5; return inner()}\n\
              print(outer())"
        ),
        "5\n"
    );
    // A strict eval's `var` does not leak into the global object.
    assert_eq!(
        eval("'use strict'; eval('var leaked = 1'); print(typeof leaked)"),
        "undefined\n"
    );
    // An *assignment* to an undeclared name is still a ReferenceError in strict mode;
    // only a declaration creates a binding of the eval's own.
    assert_eq!(
        throws("'use strict'; eval('undeclared_thing = 1')"),
        // The name is quoted, as `JS_ThrowReferenceError(ctx, "'%s' is not defined")` does.
        "ReferenceError: 'undeclared_thing' is not defined\n    \
         at <eval> (<input>:1:1)\n    at <eval> (<input>:1:19)"
    );
    // A *sloppy* eval has no variable environment of its own, so its `var` lands in
    // the caller's — for a top-level eval, the global object. The split is on
    // strictness alone, not on being called from a function.
    assert_eq!(
        eval("eval('var sloppy = 1'); print(typeof sloppy)"),
        "number\n"
    );
    // A sloppy assignment to a non-writable global is a silent no-op; strict mode
    // reports the same refusal as a TypeError.
    assert_eq!(
        eval(
            "(1, eval)('var ro = 1');\n\
             Object.defineProperty(globalThis, 'ro', { writable: false });\n\
             ro = 2;\n\
             print(ro)"
        ),
        "1\n"
    );
    assert_eq!(
        throws(
            "'use strict'; (1, eval)('var ro = 1');\n\
             Object.defineProperty(globalThis, 'ro', { writable: false });\n\
             ro = 2;"
        ),
        "TypeError: 'ro' is read-only\n    at <eval> (<input>:3:1)"
    );
}

// ---------------------------------------------------------------------------
// The wrapper constructors
// ---------------------------------------------------------------------------

#[test]
fn new_number_string_boolean_store_their_primitive() {
    // `new Number(1)` is a wrapper object, so every `ToPrimitive` step on it runs
    // the prototype's `valueOf`, which reads the primitive the constructor stored
    // on the receiver. Without that store the whole boxed family throws.
    assert_eq!(eval("print(new Number(1) == 1)"), "true\n");
    assert_eq!(eval("print(new String('ab') == 'ab')"), "true\n");
    assert_eq!(eval("print(new Boolean(true) == true)"), "true\n");
    // Called as a plain function there is no receiver to store into, and the
    // primitive comes back unwrapped.
    assert_eq!(
        eval("print(new Number(1) + 1, Number(5), String(new String('x')))"),
        "2 5 x\n"
    );
}

// ---------------------------------------------------------------------------
// Destructuring
// ---------------------------------------------------------------------------

/// Every expectation here was read off the reference implementation.
#[test]
fn array_patterns_drain_an_iterator() {
    assert_eq!(eval("var [a,b]=[1,2]; print(a,b)"), "1 2\n");
    // A hole skips a value rather than binding it.
    assert_eq!(eval("var [x,,y]=[1,2,3]; print(x,y)"), "1 3\n");
    // A rest element collects what is left, into a real array.
    assert_eq!(
        eval("var [x,,y,...z]=[1,2,3,4]; print(x,y,JSON.stringify(z))"),
        "1 3 [4]\n"
    );
    assert_eq!(
        eval("var [...all]=[1,2]; print(JSON.stringify(all))"),
        "[1,2]\n"
    );
    // Patterns nest, and any iterable works — a string is one.
    assert_eq!(eval("var [[p],[q]]=[[7],[8]]; print(p,q)"), "7 8\n");
    assert_eq!(eval("var [p,q]='ab'; print(p,q)"), "a b\n");
    // A default fills in only `undefined`, never `null`.
    assert_eq!(eval("var [a=1,b=2]=[5]; print(a,b)"), "5 2\n");
    assert_eq!(eval("var [a=1]=[null]; print(a)"), "null\n");
}

#[test]
fn object_patterns_box_their_source() {
    assert_eq!(eval("var {c,d:e=5}={c:3}; print(c,e)"), "3 5\n");
    // A default may itself be a template, and it is evaluated lazily.
    assert_eq!(
        eval("var a='Bar'; var {b=`${a+`a${a}`}baz`}={}; print(b)"),
        "BaraBarbaz\n"
    );
    // A rest element gets the properties the literal part did not take.
    assert_eq!(
        eval("var {a,...r}={a:1,b:2}; print(a,JSON.stringify(r))"),
        "1 {\"b\":2}\n"
    );
    // `ToObject` is what makes a null source a TypeError rather than a silent miss.
    assert_eq!(
        eval("try{var {} = null}catch(e){print(e.name)}"),
        "TypeError\n"
    );
    assert_eq!(eval("var {} = {}; print('ok')"), "ok\n");
}

#[test]
fn destructuring_assignments_keep_the_right_hand_side() {
    // The assigned value is the expression's value, and a member target is legal here
    // even though it is not in a declaration.
    assert_eq!(eval("var o={}; [o.x,o.y]=[5,6]; print(o.x,o.y)"), "5 6\n");
    assert_eq!(
        eval("var a,b; var r=[a,b]=[1,2]; print(JSON.stringify(r),a,b)"),
        "[1,2] 1 2\n"
    );
    assert_eq!(eval("var o={}; var k='z'; [o[k]]=[7]; print(o.z)"), "7\n");
    assert_eq!(eval("var a,b; ({a,b}={a:3,b:4}); print(a,b)"), "3 4\n");
}

#[test]
fn pattern_parameters_bind_locals_and_count_towards_length() {
    assert_eq!(
        eval("function f({b},[c]){return b+c} print(f({b:1},[2]))"),
        "3\n"
    );
    assert_eq!(
        eval("function f(a=1,...r){return a+r.length} print(f(undefined,2,3))"),
        "3\n"
    );
    // `.length` is the arity before the first default or rest parameter, so a
    // destructuring parameter counts as one and a defaulted one ends the count.
    assert_eq!(eval("print((([a,b]) => {}).length)"), "1\n");
    assert_eq!(eval("print(((c,[a,b]=1,d)=>{}).length)"), "1\n");
    assert_eq!(
        eval("print(((a,b=1,c)=>{}).length, ((...r)=>{}).length)"),
        "1 0\n"
    );
}

#[test]
fn a_tagged_template_passes_the_call_site_object() {
    assert_eq!(eval("print(String.raw `a${1}b`)"), "a1b\n");
    // `raw` is the source text, so an escape is not expanded.
    assert_eq!(eval("print(String.raw `x\\ty`)"), "x\\ty\n");
    // The tag receives the cooked chunks and the substitutions, and a member tag keeps
    // its receiver as `this`.
    assert_eq!(
        eval("function t(s,...v){return s[0]+'|'+s.raw[0]+'|'+v.join()} print(t`x\\ty${2}z`)"),
        "x\ty|x\\ty|2\n"
    );
    assert_eq!(
        eval("var o={n:5,m(s){return this.n+s[0]}}; print(o.m`!`)"),
        "5!\n"
    );
}

// ---------------------------------------------------------------------------
// with
// ---------------------------------------------------------------------------

#[test]
fn with_puts_an_object_in_front_of_every_scope() {
    // The object shadows a global and a local alike: the Object Environment Record sits
    // between the block and the function's own bindings.
    assert_eq!(eval("var o={x:1},x=2; with(o){print(x)}"), "1\n");
    assert_eq!(
        eval("function f(){var x=2; with({x:1}) return x} print(f())"),
        "1\n"
    );
    // A store writes through to the object that supplied the name.
    assert_eq!(eval("var o={x:1},x=2; with(o){x=5} print(x,o.x)"), "2 5\n");
    // Nested blocks resolve innermost first.
    assert_eq!(
        eval("var o1={x:1},o2={y:2}; with(o1){with(o2){print(x,y)}}"),
        "1 2\n"
    );
    // A name the object does not have falls through to the ordinary lookup.
    assert_eq!(
        eval("var o={x:1}; with(o){print(typeof nope)}"),
        "undefined\n"
    );
    // A function created inside the block keeps seeing the object, because the boxed
    // object is a captured local.
    assert_eq!(
        eval("var f; with({z:1}){f=function(){return z}} print(f())"),
        "1\n"
    );
}

#[test]
fn eval_inside_with_sees_the_object() {
    assert_eq!(eval("var o={x:'o1'}; with(o){print(eval('x'))}"), "o1\n");
    // A write through an `eval` reaches the object too.
    assert_eq!(
        eval("var o={x:'o1'}; with(o){eval('x=7')} print(o.x)"),
        "7\n"
    );
    // The innermost object wins, and a name it lacks comes from the enclosing one.
    assert_eq!(
        eval("var o1={x:'a',y:'b'},o2={x:'c'}; with(o1){with(o2){print(eval('x'),eval('y'))}}"),
        "c b\n"
    );
}

// ---------------------------------------------------------------------------
// Arrows inherit `this`, `arguments` and `new.target`
// ---------------------------------------------------------------------------

#[test]
fn an_arrow_reads_the_enclosing_functions_bindings() {
    // An arrow has no `this` of its own, so the enclosing function materialises its
    // receiver into a local and the arrow captures it.
    assert_eq!(
        eval("'use strict'; function f(){return (()=>this)()} print(f.call('t'))"),
        "t\n"
    );
    assert_eq!(
        eval("var o={m(){return (()=>this)()}}; print(o.m()===o)"),
        "true\n"
    );
    // Two levels deep is still the outermost function's receiver.
    assert_eq!(
        eval("'use strict'; function f(){return (()=>()=>this)()()} print(f.call('x'))"),
        "x\n"
    );
    // The same holds for `arguments`, which is likewise the enclosing function's.
    assert_eq!(
        eval("function f(){return (()=>arguments.length)()} print(f(1,2))"),
        "2\n"
    );
    // `new.target` is lexical too, and `undefined` for an ordinary call.
    assert_eq!(
        eval("function f(){return new.target} print(f(), new f()===f)"),
        "undefined true\n"
    );
    assert_eq!(
        eval("function f(){return (()=>new.target)()} print(new f()===f)"),
        "true\n"
    );
}

#[test]
fn eval_inherits_the_callers_this_and_new_target() {
    // A direct eval runs in the caller's function context, so both are visible even
    // though the eval'd source is a bare script.
    assert_eq!(
        eval("'use strict'; function f(){return eval('this')} print(f.call('v'))"),
        "v\n"
    );
    assert_eq!(
        eval("function f(){return eval('new.target')} print(new f()===f)"),
        "true\n"
    );
    // Through an arrow the lookup skips the arrow's own frame, which has neither.
    assert_eq!(
        eval("'use strict'; function f(){return (()=>eval('this'))()} print(f.call('v'))"),
        "v\n"
    );
    assert_eq!(
        eval("'use strict'; function f(){return (()=>eval('new.target'))()} print(new f()===f)"),
        "true\n"
    );
}

// ---------------------------------------------------------------------------
// Classes
// ---------------------------------------------------------------------------

#[test]
fn class_members_land_on_the_right_object() {
    // Methods and accessors go on the prototype, `static` ones on the constructor —
    // and none of them is enumerable, which is the whole difference from an object
    // literal.
    assert_eq!(eval("class A{m(){return 1}} print(new A().m())"), "1\n");
    assert_eq!(eval("class A{static s(){return 2}} print(A.s())"), "2\n");
    assert_eq!(eval("class A{get g(){return 3}} print(new A().g)"), "3\n");
    assert_eq!(
        eval("class A{m(){}} print(Object.keys(A.prototype).length)"),
        "0\n"
    );
    // `static` is a legal method *name* as well as a modifier.
    assert_eq!(
        eval(
            "class P{get=()=>'123'; static(){return 42}} var p=new P(); print(p.get(),p.static())"
        ),
        "123 42\n"
    );
    // A class constructor may not be called without `new`.
    assert_eq!(
        eval("class A{} try{A()}catch(e){print(e.name)}"),
        "TypeError\n"
    );
}

#[test]
fn a_class_computed_member_key_lands_on_the_right_object() {
    // A computed key is evaluated before the method's closure and sits under it, because
    // `define_method_computed` pops `function, key, object`. Emitting the key after the
    // `fclosure` and swapping the two put the prototype below the closure: the method landed
    // on the function and `class A { ['m'](){} }` left `A` itself `undefined`.
    assert_eq!(
        eval(r#"class A{['m'](){return 1}} print(typeof A, new A().m())"#),
        "function 1\n"
    );
    assert_eq!(
        eval(r#"class A{static ['s'](){return 2}} print(A.s())"#),
        "2\n"
    );
    assert_eq!(
        eval(r#"class A{get ['g'](){return 3}} print(new A().g)"#),
        "3\n"
    );
    assert_eq!(
        eval(r#"class A{['m'](){}} print(Object.keys(A.prototype).length, typeof new A().m)"#),
        "0 function\n"
    );
    // The name is inferred from the key, and a duplicated key overwrites like a literal one.
    assert_eq!(eval(r#"class A{['m'](){}} print(new A().m.name)"#), "m\n");
    assert_eq!(
        eval(
            r#"class A{['a'+'b'](){return 4} ['m'](){return 5}} print(Object.getOwnPropertyNames(A.prototype).join())"#
        ),
        "constructor,ab,m\n"
    );
    // Keys are evaluated once each, in source order, before their functions.
    assert_eq!(
        eval(
            "var log=[]; class A{[log.push('k1')](){} static [log.push('k2')](){} ['f']=1} print(log.join())"
        ),
        "k1,k2\n"
    );
    // `super` needs the method's `[[HomeObject]]`, which a computed method has to carry too.
    assert_eq!(
        eval(
            "class A{m(){return 6}} class B extends A{['m'](){return super.m()}} print(new B().m())"
        ),
        "6\n"
    );
}

#[test]
fn a_class_binds_its_own_name_inside_the_body() {
    assert_eq!(
        eval("var E1=class E{static F(){return E}}; print(E1===E1.F())"),
        "true\n"
    );
    assert_eq!(
        eval("class A{static m(){return A}} print(A.m()===A)"),
        "true\n"
    );
    // The static field initialiser sees the class too — and inside a *function*, where the
    // binding is a closure variable rather than a local.
    assert_eq!(
        eval("class S{static x=42;static y=S.x;static z=this.x} print(S.x,S.y,S.z)"),
        "42 42 42\n"
    );
    assert_eq!(
        eval("function f(){class S{static x=42;static y=S.x} return S.y} print(f())"),
        "42\n"
    );
}

#[test]
fn extends_inherits_both_chains() {
    assert_eq!(
        eval("class A{f(){return 1}} class B extends A{} print(new B().f())"),
        "1\n"
    );
    // The instance must be a `new.target` instance, so a derived constructor's `super()`
    // has to build an object of the *subclass* prototype.
    assert_eq!(
        eval("class A{constructor(){this.v=1}} class B extends A{} print(new B().v)"),
        "1\n"
    );
    assert_eq!(
        eval(
            "class A{constructor(){this.v=1}} class B extends A{} class C extends B{} print(new C().v)"
        ),
        "1\n"
    );
    // `new` on a bound function constructs its target, so the instance is a target one.
    assert_eq!(
        eval(
            "function C(a){this.x=a} var g=C.bind(null,1); var r=new g(); print(r.x, r instanceof C)"
        ),
        "1 true\n"
    );
}

#[test]
fn super_reads_writes_and_calls_through_the_home_object() {
    assert_eq!(
        eval("class A{f(){return 1}} class B extends A{h(){return super.f()}} print(new B().h())"),
        "1\n"
    );
    assert_eq!(
        eval(
            "class A{static F(){return -1}} class B extends A{static H(){return super['F']()}} print(B.H())"
        ),
        "-1\n"
    );
    // A getter found on the parent prototype runs with the *instance* as `this`.
    assert_eq!(
        eval(
            "class A{get g(){return this.v}} class B extends A{constructor(){super();this.v=9} h(){return super.g}} print(new B().h())"
        ),
        "9\n"
    );
    // `delete super.x` is refused rather than deleting the parent's property.
    assert_eq!(
        eval("var a={f(){delete super.a}}; try{a.f()}catch(e){print(e.name)}"),
        "ReferenceError\n"
    );
    // A spread argument has no tail form — `tail_call` takes its arguments one at a time,
    // while `f(...xs)` builds an array and goes through `apply` — so a call in tail position
    // falls back to an ordinary one. Neither shape compiled at all before that fallback.
    assert_eq!(
        eval(
            r"class A{f(a,b){return a+b}} class B extends A{h(){return super.f(...[1,2])}} print(new B().h())"
        ),
        "3\n"
    );
    assert_eq!(
        eval("function f(a){return a} function g(){return f(...[7])} print(g())"),
        "7\n"
    );
}

#[test]
fn a_short_circuited_optional_chain_is_still_a_receiver() {
    // `(a?.b)()` keeps `a` as `this`, and a short-circuited one calls `undefined` so the
    // call throws instead of silently yielding `undefined`.
    assert_eq!(
        eval("var a={b(){return this._b},_b:{c:42}}; print((a?.b)().c, (a?.['b'])().c)"),
        "42 42\n"
    );
    assert_eq!(
        eval("var z=null; try{(z?.b)()}catch(e){print(e.name)}"),
        "TypeError\n"
    );
    // `delete` on a skipped chain answers `true`: there was nothing to delete.
    assert_eq!(
        eval("var a={b:{c:2}},z=null; print(delete z?.b.c, delete a?.b.c, JSON.stringify(a))"),
        "true true {\"b\":{}}\n"
    );
}

// ---------------------------------------------------------------------------
// Generators
// ---------------------------------------------------------------------------

#[test]
fn a_generator_pauses_and_resumes_its_frame() {
    // The body does not run until the first `next()`, and the value passed to `next`
    // becomes the value of the `yield` expression.
    assert_eq!(
        eval(
            "function* g(){yield 1} var it=g(); print(JSON.stringify(it.next()),JSON.stringify(it.next()))"
        ),
        "{\"value\":1,\"done\":false} {\"done\":true}\n"
    );
    assert_eq!(
        eval(
            "function* g(){var x=yield 1; yield x*2} var it=g(); it.next(); print(JSON.stringify(it.next(5)))"
        ),
        "{\"value\":10,\"done\":false}\n"
    );
    // A `return` leaves the frame's locals and operand stack intact across the pause.
    assert_eq!(
        eval(
            "function* g(){var a=1; yield a; a=2; yield a} var it=g(); it.next(); print(JSON.stringify(it.next()))"
        ),
        "{\"value\":2,\"done\":false}\n"
    );
    // `return(v)` finishes the generator with that value, even before it started.
    assert_eq!(
        eval("function* g(){yield 1} var it=g(); print(JSON.stringify(it.return(9)))"),
        "{\"value\":9,\"done\":true}\n"
    );
    assert_eq!(
        eval("function* g(){} var it=g(); print(JSON.stringify(it.return(5)))"),
        "{\"value\":5,\"done\":true}\n"
    );
    // `throw(e)` is delivered at the `yield`, so the body's own `try` catches it.
    assert_eq!(
        eval(
            "function* g(){try{yield 1}catch(e){yield 'caught:'+e}} var it=g(); it.next(); print(JSON.stringify(it.throw('boom')))"
        ),
        "{\"value\":\"caught:boom\",\"done\":false}\n"
    );
}

#[test]
fn yield_star_forwards_the_inner_iterator() {
    assert_eq!(
        eval(
            "function* o(){yield* [2,3]} var it=o(); print(JSON.stringify(it.next()),JSON.stringify(it.next()),JSON.stringify(it.next()))"
        ),
        "{\"value\":2,\"done\":false} {\"value\":3,\"done\":false} {\"done\":true}\n"
    );
    // The delegate's return value becomes the value of the `yield*` expression.
    assert_eq!(
        eval(
            "function* i(){yield 1; return 'end'} function* o(){var r=yield* i(); yield r} var it=o(); print(JSON.stringify(it.next())); print(JSON.stringify(it.next())); print(JSON.stringify(it.next()))"
        ),
        "{\"value\":1,\"done\":false}\n{\"value\":\"end\",\"done\":false}\n{\"done\":true}\n"
    );
}

#[test]
fn a_generator_is_iterable_and_not_a_constructor() {
    // `for (… of …)` and the array spread both drive it through `next`.
    assert_eq!(
        eval(
            "function* g(){yield 1; yield 2} var t=[]; for (var x of g()) t.push(x); print(t.join())"
        ),
        "1,2\n"
    );
    assert_eq!(
        eval("function* g(){yield 1; yield 2} print([...g()].join())"),
        "1,2\n"
    );
    // A pattern drains it, and a `return` value is not a yielded element.
    assert_eq!(
        eval("function* g(){return 0} var [x]=g(); print(x)"),
        "undefined\n"
    );
    // A generator function has no `[[Construct]]`.
    assert_eq!(
        eval("function* G(){} try{new G()}catch(e){print(e.name, e.message)}"),
        "TypeError G is not a constructor\n"
    );
}

// ---------------------------------------------------------------------------
// Symbols
// ---------------------------------------------------------------------------

#[test]
fn a_symbol_is_a_unique_key_that_is_not_a_string() {
    // Identity, not description: two symbols with the same text are two different keys.
    assert_eq!(
        eval("print(Symbol()===Symbol(), Symbol.for('k')===Symbol.for('k'))"),
        "false true\n"
    );
    // A symbol key and a string key coexist on one object and are invisible to each
    // other. `Object.keys` and `JSON.stringify` skip the symbol; only
    // `getOwnPropertySymbols` and `Reflect.ownKeys` report it.
    assert_eq!(
        eval(
            "var o={}; var s=Symbol('a'); o[s]=1; o.a=2; print(o[s], o.a, Object.keys(o).length, Object.getOwnPropertySymbols(o).length, JSON.stringify(o), s in o)"
        ),
        "1 2 1 1 {\"a\":2} true\n"
    );
    assert_eq!(
        eval("print(Reflect.ownKeys({a:1,[Symbol('s')]:2}).map(String).join())"),
        "a,Symbol(s)\n"
    );
}

#[test]
fn symbol_converts_to_a_string_only_on_request() {
    assert_eq!(
        eval(
            "print(typeof Symbol(), String(Symbol('x')), Symbol().description, Object.prototype.toString.call(Symbol()))"
        ),
        "symbol Symbol(x) undefined [object Symbol]\n"
    );
    // `ToString` of a symbol is a TypeError, in concatenation and in a template alike.
    assert_eq!(
        eval("try{''+Symbol()}catch(e){print(e.name)}"),
        "TypeError\n"
    );
    assert_eq!(
        eval("try{print(`${Symbol()}`)}catch(e){print(e.name)}"),
        "TypeError\n"
    );
    // `new Symbol()` has no `[[Construct]]`.
    assert_eq!(
        eval("try{new Symbol()}catch(e){print(e.name, e.message)}"),
        "TypeError Symbol is not a constructor\n"
    );
}

#[test]
fn well_known_symbols_drive_the_protocols() {
    // `Symbol.toStringTag` overrides the class name in `Object.prototype.toString`.
    assert_eq!(
        eval("var o={[Symbol.toStringTag]:'M'}; print(Object.prototype.toString.call(o))"),
        "[object M]\n"
    );
    // `Symbol.toPrimitive` takes over conversion, and is handed the hint.
    assert_eq!(
        eval("var o={[Symbol.toPrimitive](h){return h}}; print(`${o}`)"),
        "string\n"
    );
    // `Symbol.iterator` makes any object iterable — no special case in the engine.
    assert_eq!(
        eval(
            "var o={[Symbol.iterator](){var i=0;return{next:()=>({value:i++,done:i>2})}}}; print([...o].join())"
        ),
        "0,1\n"
    );
    // The built-in types advertise iteration through the same symbol, so a script can
    // drive them by hand.
    assert_eq!(
        eval(
            "var it=[1,2][Symbol.iterator](); print(JSON.stringify(it.next()), JSON.stringify(it.next()), JSON.stringify(it.next()))"
        ),
        "{\"value\":1,\"done\":false} {\"value\":2,\"done\":false} {\"done\":true}\n"
    );
    assert_eq!(
        eval("print([...'ab'].join(), typeof Symbol.iterator)"),
        "a,b symbol\n"
    );
}

#[test]
fn eval_hands_its_scope_to_the_closures_it_builds() {
    // A closure created by `eval` outlives the eval, so it has to keep reading the
    // caller's binding — and each iteration of `for (let i …)` is a *different*
    // binding, because the loop variable is copied per iteration.
    assert_eq!(
        eval(
            "var tab=[]; for(let i=0;i<3;i++) eval('tab.push(function(){return i})');\n\
             print(tab[0](), tab[1](), tab[2]())"
        ),
        "0 1 2\n"
    );
    // The eval may sit in a nested function, in which case the binding it captures
    // belongs to that function's *caller*.
    assert_eq!(
        eval(
            "var tab=[];\n\
             for(let i=0;i<3;i++){ let f=function(){ eval('tab.push(function(){return i})') }; f() }\n\
             print(tab[0](), tab[1](), tab[2]())"
        ),
        "0 1 2\n"
    );
    // Two loops in a row use the same name, so name lookup alone cannot tell them
    // apart: the compiler records which slot each call site means.
    assert_eq!(
        eval(
            "var a=[], b=[];\n\
             for(let i=0;i<3;i++) eval('a.push(function(){return i})');\n\
             for(let i=0;i<3;i++) eval('b.push(function(){return i})');\n\
             print(a.map(f=>f()).join(), b.map(f=>f()).join())"
        ),
        "0,1,2 0,1,2\n"
    );
}

#[test]
fn eval_in_a_closure_that_escaped_its_declaring_frame() {
    // A direct `eval` resolves a name of an *enclosing* function. When the closure holding
    // the `eval` outlives that function, the frame the name lived in is gone — so the
    // compiler forwards the binding into the closure of the function that calls `eval`,
    // exactly as a written reference would be. Before that, the site pointed at a frame by
    // stack distance and this was a `ReferenceError`.
    assert_eq!(
        eval(
            "function b(){ let x = 1; return function(){ return eval('x') } }\n\
             print(b()())"
        ),
        "1\n"
    );
    // The same for a parameter (`Arg` slot) and for a `const`.
    assert_eq!(
        eval("function p(v){ return () => eval('v') } print(p(7)())"),
        "7\n"
    );
    assert_eq!(
        eval("function k(){ const c = 9; return () => eval('c') } print(k()())"),
        "9\n"
    );
    // Two levels up at once, so each intermediate function needs its own forwarding entry.
    assert_eq!(
        eval(
            "function o(){ let a = 5; return function(){ let b = 7; return function(){ return eval('a + b') } } }\n\
             print(o()()())"
        ),
        "12\n"
    );
    // The forwarded binding is a live cell, not a copy: a store through the eval is seen by
    // every other closure sharing it.
    assert_eq!(
        eval(
            "function h(){ let n = 0; return [function(){ eval('n++') }, function(){ return n }] }\n\
             var t = h(); t[0](); t[0](); print(t[1]())"
        ),
        "2\n"
    );
    // Read-only still holds through the forwarding, and the two reasons stay apart: a
    // forwarded `const` throws even in sloppy mode, a forwarded function-expression name
    // throws only in strict mode.
    assert_eq!(
        eval(
            "function c(){ const z = 1; return () => { try { eval('z = 2') } catch(e) { return e.name } } }\n\
             print(c()())"
        ),
        "TypeError\n"
    );
    assert_eq!(
        eval(
            "var f = function n(){ return function(){ eval('n = 1'); return n } };\n\
             var g = f(); print(g() === f)"
        ),
        // The sloppy store is dropped silently, so the name still holds the function.
        "true\n"
    );
    assert_eq!(
        eval(
            "var f = function n(){ 'use strict'; return function(){ try { eval('n = 1') } catch(e) { return e.name } } };\n\
             print(f()())"
        ),
        "TypeError\n"
    );
    // …and a closure that names an enclosing binding *and* one of its own still shadows
    // correctly, because the site's own entries come first.
    assert_eq!(
        eval(
            "function s(){ let a = 1; function i(){ let a = 2; return eval('a') } return i() + a }\n\
             print(s())"
        ),
        "3\n"
    );
    // A *write* through the eval has to reach the forwarded cell too, not just a read: the
    // reference the eval builds is resolved to a cell as well, and that path indexed the
    // calling frame's slot table instead of its closure, which silently dropped every store
    // to an enclosing function's `var`/`let`.
    assert_eq!(
        eval(
            "function w(){ var a = 4; function h(b){ eval(b) } h('a = 3'); return a }\n\
             print(w())"
        ),
        "3\n"
    );
    assert_eq!(
        eval(
            "function w2(){ let a = 4; function h(b){ return eval(b) } h('a = 3'); return a }\n\
             print(w2())"
        ),
        "3\n"
    );
    // The *reference* has to agree with the read. A name the compiler could only resolve
    // as "a global" inside an eval-made closure went through `global_reference`, which
    // consulted the eval scopes and the global object but not the closure's own
    // `eval_scope` table — so `x = 9` read the captured `x` on the way out and yet
    // *created* a global on the way in, leaving `x` at 4:
    //
    // ```js
    // function t(){ var x = 4; var f = eval("function act(){ eval('') ; x = 9 } act") }
    // t()()   // 4, and `x` on globalThis — before the fix
    // ```
    //
    // The inner `eval(String())` is what forces the general path: without it the closure's
    // `x` is an ordinary forwarded reference and the store already landed right.
    assert_eq!(
        eval(
            "function t(){ var x = 4; var f = eval('function act(){ eval(String()) ; x = 9 } act');\n\
             f(); return [x, typeof globalThis.x] }\n\
             print(t().join())"
        ),
        "9,undefined\n"
    );
    // Strict mode reads the same table, so the store is not a `ReferenceError` either.
    assert_eq!(
        eval(
            "function t(){ 'use strict'; var x = 4;\n\
             var f = eval('function act(){ eval(String()) ; x = 9 } act');\n\
             f(); return [x, typeof globalThis.x] }\n\
             print(t().join())"
        ),
        "9,undefined\n"
    );
    // `let` plus a nested arrow, so the reference goes through a closure entry one hop
    // further out. A name that exists *nowhere* still creates the global — the sloppy
    // write §9.1.1.4.6 asks for.
    assert_eq!(
        eval(
            "function t(){ let n = 1;\n\
             var g = eval('function act(){ return (function(){ eval(String()) ; n = 2; return n })() } act');\n\
             return [g(), n] }\n\
             print(t().join())"
        ),
        "2,2\n"
    );
    assert_eq!(
        eval(
            "function t(){ var f = eval('function act(){ eval(String()) ; zq = 7 } act'); f() }\n\
             t(); print(typeof globalThis.zq)"
        ),
        "number\n"
    );
}

#[test]
fn a_closure_sees_the_vars_its_eval_declared() {
    // A `var` a **strict** eval declares lives in a variable environment of its own
    // (§19.2.1.3 gives it a fresh one), and a closure the eval builds has to reach that
    // environment afterwards. It could not: the eval's own scope was a
    // `BTreeMap<String, Value>` while a closure's `EvalScope` was a name→cell table, so the
    // two ends of one binding were two different tables. The closure read *nothing* — the
    // symptom was `[null, null]` where node answers `[5, null]`, which is five failures in
    // `test/staging`'s exhaustive eval cases.
    //
    // The fix makes the eval's own scope cell-backed and hangs everything else it sees off
    // `EvalScope::parent`, so one handle taken at closure-creation time reaches it all.
    assert_eq!(
        eval(
            "var g = 1;\n\
             function t(){ var c = eval('var g = 5; (function(){ return g })'); return [c(), g] }\n\
             print(t().join())"
        ),
        // This eval is *sloppy*, so its `var g` is declared in `t`'s variable environment:
        // both the closure and `t` itself see 5, and the global `g` is untouched. Node
        // answers the same.
        "5,5\n"
    );
    // …and a strict *caller* is the same: declaring `var v` inside the eval does not write
    // the caller's `v` (`eval-code/direct/var-env-var-strict-caller`), which is what makes
    // the closure a separate binding rather than an alias.
    assert_eq!(
        eval(
            "function t(){ 'use strict'; var v = 0;\n\
             var c = eval('var v = 1; (function(){ return v })');\n\
             return [c(), v] }\n\
             print(t().join())"
        ),
        "1,0\n"
    );
    // The cell is *shared*, not copied: a closure that writes it must be seen by the next
    // call, so the compile-time and run-time views are one binding.
    assert_eq!(
        eval(
            "function t(){ var c = eval('var n = 0; (function(){ return ++n })'); return [c(), c(), c()] }\n\
             print(t().join())"
        ),
        "1,2,3\n"
    );
    // A function declaration inside a strict eval lands in that same environment, so a
    // call from a nested closure hoists normally.
    assert_eq!(
        eval(
            "function t(){ 'use strict'; return eval('(function(){ return h() })(); function h(){ return 3 }') }\n\
             print(t())"
        ),
        "3\n"
    );
    // A value map could not have carried this either: the binding is *created* when the
    // declaration is instantiated and only then assigned, so a closure built by the same
    // eval's hoisted function has to observe the assignment.
    assert_eq!(
        eval(
            "function t(){ var c = eval('var o = 1; (function(){ return eval(\"var p = 2; (function(){ return o + p })\") })');\n\
             return c()() }\n\
             print(t())"
        ),
        "3\n"
    );
    // Sloppy eval still declares into the *caller's* variable environment and still leaks
    // nothing to the global object.
    assert_eq!(
        eval(
            "function t(){ return eval('var q = 4; 1'), typeof q }\n\
             print(t()); print(typeof globalThis.q)"
        ),
        // `q` is `t`'s own variable once the eval has run, so inside `t` it is a number —
        // and it is *not* on the global object.
        "number\nundefined\n"
    );
}

#[test]
fn a_direct_eval_in_the_middle_of_a_chain_is_still_direct() {
    // `eval(...)` as the *object* of a member expression never reaches `Compiler::expr`:
    // the outermost `Member` goes to `chain_link`, which walks the links itself. The
    // direct-eval bookkeeping therefore has to happen there too. Without it no `EvalSite`
    // is recorded, the call is read as an *indirect* one, and the eval lands in the global
    // environment — so a local read through the chain was a `ReferenceError` while the
    // parenthesised form, which does go through `expr`, worked.
    assert_eq!(
        eval("function f(){ var x = [1, 2]; return eval('x').length } print(f())"),
        "2\n"
    );
    // A parameter and a computed read, so the receiver is not the only shape covered.
    assert_eq!(
        eval("function f(a){ return eval('a')[0] } print(f([7]))"),
        "7\n"
    );
    // …and the materialisation that comes with a site is what keeps the binding alive:
    // `x` has to be in a cell for the eval to see it. Read and write both.
    assert_eq!(
        eval("function f(){ var n = 1; eval('n = 5').toFixed(); return n } print(f())"),
        "5\n"
    );
    // `arguments` is the case the upstream corpus noticed: with no site the eval got no
    // arguments object either, so `eval('arguments').length` inside a parameterised
    // function answered `0` (or threw) on every call.
    assert_eq!(
        eval("function g(a, b){ return eval('arguments').length } print(g(1, 2))"),
        "2\n"
    );
    // A call in a longer chain and through `?.`, which takes the optional-chain path.
    assert_eq!(
        eval("function h(s){ return eval('s').toUpperCase().length } print(h('ab'))"),
        "2\n"
    );
    // `eval?.(x)` is the opposite case: §13.3.6.1 evaluates it through `EvaluateCall`
    // with the reference dropped, so it is an **indirect** eval and must *not* see the
    // caller's bindings. Recording a site for it would have made the local `a` win.
    assert_eq!(
        eval(
            "var a = 'global';\n\
             function fn(){ var a = 'local'; return eval?.('a') }\n\
             print(fn())"
        ),
        "global\n"
    );
}

#[test]
fn eval_respects_a_read_only_binding() {
    // A local `const` is as read-only through `eval` as it is directly.
    assert_eq!(
        eval(
            "function f(){const a=1; try{eval('a = 2'); print('no throw')}catch(e){print(e.name)}} f()"
        ),
        "TypeError\n"
    );
    // The name of a named function expression is read-only too, but only strict mode
    // reports the attempt — a sloppy store is silently dropped, the same as a direct one.
    assert_eq!(
        eval("var f=function n(){eval('n = 1'); return n}; print(f()===f)"),
        "true\n"
    );
    assert_eq!(
        eval(
            "var f=function n(){'use strict'; eval('n = 1')}; try{f(); print('no throw')}catch(e){print(e.name)}"
        ),
        "TypeError\n"
    );
    // …and the same holds when the assignment goes through a nested arrow, which
    // reaches the binding via a closure entry rather than a local slot.
    assert_eq!(
        eval("var f=function n(){ (()=>{n=1})(); return n }; print(f()===f)"),
        "true\n"
    );
    assert_eq!(
        eval(
            "var f=function n(){ 'use strict'; (()=>{n=1})() }; try{f(); print('no throw')}catch(e){print(e.name)}"
        ),
        "TypeError\n"
    );
}

#[test]
fn parameter_expressions_get_their_own_variable_environment() {
    // A default expression makes the parameter list a scope of its own: the body's `var a`
    // is a different binding, so the closure still sees the parameter.
    assert_eq!(
        eval(
            "var f = function f(a = 1, p = () => a) { var a = 2; return [a, p()] };\n\
             print(f().join())"
        ),
        "2,1\n"
    );
    // A destructured parameter behaves the same way.
    assert_eq!(
        eval(
            "var g = ({x} = {x: 7}, p = () => x) => { var x = 9; return [x, p()] }; print(g().join())"
        ),
        "9,7\n"
    );
    // …and so does a body that leaves the parameter alone.
    assert_eq!(
        eval("var g = ({x} = {x: 7}, p = () => x) => [x, p()]; print(g().join())"),
        "7,7\n"
    );
    // `arguments` exists twice as well, and the parameter list's copy is the one its
    // closures see: the arrow returns `f`'s arguments, not its own call's.
    assert_eq!(
        eval("var f = function f(a, b = () => arguments) { return b()[0] }; print(f(9))"),
        "9\n"
    );
    // A parameter list does not see the body's `var`s, so this `c` is the global one.
    assert_eq!(
        eval(
            "var c = 'global';\n\
             var f = (a = 1, p = () => c) => { var c = 2; return [c, p()] };\n\
             print(f().join())"
        ),
        "2,global\n"
    );
}

#[test]
fn eval_in_a_parameter_list_belongs_to_the_caller() {
    // A `var` a sloppy eval declares goes into the caller's variable environment, not onto
    // the global object — and a direct eval inside a parameter list puts it in the
    // parameter environment, which its closures and the body both see.
    assert_eq!(
        eval(
            "var c = 'global';\n\
             var f = function f(a = eval('var c = 1')) { return c };\n\
             print(f(), c)"
        ),
        "1 global\n"
    );
    // A closure born in the parameter list sees it…
    assert_eq!(
        eval(
            "var c = 'global';\n\
             var f = (a = eval('var c = 1'), p = () => c) => { var c = 2; return [c, p()] };\n\
             print(f().join(), c)"
        ),
        "2,1 global\n"
    );
    // …including when the variable shadows an enclosing function's own binding.
    assert_eq!(
        eval(
            "function t() {\n\
                 var c = 'outer';\n\
                 function f(a = eval('var c = 1'), p = () => c) { return [p(), c] }\n\
                 return [f().join(), c]\n\
             }\n\
             print(t().join(' '))"
        ),
        "1,1 outer\n"
    );
    // An *indirect* eval has no caller scope at all, so its `var` is a global.
    assert_eq!(
        eval(
            "function t() { (1, eval)('var indirect = 1') }\n\
             t(); print(typeof indirect)"
        ),
        "number\n"
    );
}

#[test]
fn eval_inherits_the_callers_super() {
    // An eval'd body is not a method, but it runs inside one: `super.x` resolves against
    // the caller's `[[HomeObject]]`, which is what `special_object 4` already walks to.
    assert_eq!(
        eval(
            "var o1 = { x: 1 };\n\
             var o2 = { f() { return eval('super.x') } };\n\
             o2.__proto__ = o1;\n\
             print(o2.f())"
        ),
        "1\n"
    );
    // The receiver is still `this`, so a `super` method call gets the right one.
    assert_eq!(
        eval(
            "var o1 = { f() { return this } };\n\
             var o2 = { f() { return (() => eval('super.f()'))() } };\n\
             o2.__proto__ = o1;\n\
             print(o2.f() === o2)"
        ),
        "true\n"
    );
    // Outside a method there is no home object, so `super.x` stays a syntax error, and the
    // position is the `.` — the reference consumes `super` before it checks.
    assert_eq!(
        throws("eval('super.x')"),
        // Bare message, with the position on the stack rather than in it.
        "SyntaxError: 'super' is only valid in a method\n    \
         at <input>:1:6\n    at <eval> (<input>:1:5)"
    );
}

#[test]
fn eval_reads_the_derived_constructors_this_cell() {
    // A direct eval's capabilities are decided **lexically**, by the function the call
    // site sits in — not by what happens to be on the stack when the string runs. A
    // derived constructor's `this` starts in the dead zone and only `super()` fills it,
    // and the eval reads that same cell, so it sees the very object the constructor is
    // building (and the `ReferenceError` before it is initialised).
    assert_eq!(
        eval(
            "class Base { constructor() { this.base = 1 } }\n\
             var log = [];\n\
             class Derived extends Base {\n\
                 constructor() { super(); log.push(eval('this.base'), eval('this') === this) }\n\
             }\n\
             new Derived();\n\
             class Dead extends Base {\n\
                 constructor() {\n\
                     try { eval('this') } catch (e) { log.push(e.name + ': ' + e.message) }\n\
                     super();\n\
                 }\n\
             }\n\
             new Dead();\n\
             class ViaEval extends Base {\n\
                 constructor() { eval('super()'); log.push(this.base) }\n\
             }\n\
             new ViaEval();\n\
             print(log.join('|'))"
        ),
        // `eval('super()')` is a call the constructor itself could have written: it
        // initialises `this` and returns the parent's instance.
        "1|true|ReferenceError: this is not initialized|1\n"
    );
    // `new.target` belongs to the calling function, and the value an eval sees is not a
    // copy — `new F()` and `F()` differ.
    assert_eq!(
        eval(
            "function F() { this.ok = eval('new.target === F') }\n\
             print(new F().ok, F())"
        ),
        "true undefined\n"
    );
    // The `[[HomeObject]]` of the eval's call site outlives the method that owns it: an
    // arrow that escaped after `f()` returned still resolves `super` against the object
    // `f` was defined on. Changing the prototype afterwards is therefore visible.
    assert_eq!(
        eval(
            "var o = { tag: 7, f() { return () => eval('super.tag') } };\n\
             Object.setPrototypeOf(o, { tag: 8 });\n\
             var escaped = o.f();\n\
             Object.setPrototypeOf(o, Object.prototype);\n\
             print(escaped())"
        ),
        "undefined\n"
    );
}

#[test]
fn eval_sees_the_class_name_of_its_own_scope() {
    // A class's inner name is a `const` of the class scope, and a field initialiser is a
    // synthetic function whose *dynamic* parent is the constructor — so a name it meets
    // in a string cannot be resolved by walking frames. It has to travel through the
    // compiler's static chain, one entry per scope, which is what makes the *inner*
    // `Shadow` answer rather than the same-named binding of the block before it
    // (`class-fields/fields-{instance,static}-class-name-binding-eval`).
    assert_eq!(
        eval(
            "{ class Shadow { static tag = 'outer' } }\n\
             { class Shadow { static tag = 'inner';\n\
                              arrow = () => eval('Shadow');\n\
                              direct = eval('Shadow');\n\
                              m() { return eval('Shadow') } }\n\
               var s = new Shadow();\n\
               print(s.arrow().tag, s.direct.tag, s.m().tag) }"
        ),
        "inner inner inner\n"
    );
    // Forwarding from the outermost frame is what makes the *block* binding reachable at
    // all; a top-level `class` inside a block stays a local of the script body. With no
    // such binding in scope the name is simply not defined — and the error is the plain
    // `ReferenceError` a global lookup would give, not a silent `undefined`.
    assert_eq!(
        eval(
            "{ class Shadow { static tag = 'outer' } }\n\
             { class Holder { f = () => eval('Nope') }\n\
               try { new Holder().f() } catch (e) { print(e.name + ': ' + e.message) } }"
        ),
        "ReferenceError: 'Nope' is not defined\n"
    );
}

#[test]
fn object_prototype_has_a_proto_accessor() {
    // `__proto__` is an ordinary accessor on `Object.prototype`, not a magic property of
    // every object — scripts read and write it constantly.
    assert_eq!(
        eval(
            "var o = {}; o.__proto__ = { x: 1 }; print(o.x, Object.getPrototypeOf(o) === o.__proto__)"
        ),
        "1 true\n"
    );
    assert_eq!(
        eval("var o = Object.create(null); print(o.__proto__ === undefined)"),
        "true\n"
    );
    // A primitive receiver is boxed, so it reports its wrapper's prototype.
    assert_eq!(eval("print((1).__proto__ === Number.prototype)"), "true\n");
    // A cycle is refused rather than creating an infinite chain — and the setter *throws*,
    // because `set __proto__` step 4 propagates `[[SetPrototypeOf]]`'s refusal rather than
    // returning quietly (the sloppy-mode swallow happens in `Set`, one level up).
    assert!(
        throws("var a = {}, b = {}; a.__proto__ = b; b.__proto__ = a;").starts_with("TypeError")
    );
    assert_eq!(
        eval("var a = {}, b = {}; a.__proto__ = b; print(Object.getPrototypeOf(a) === b)"),
        "true\n"
    );
}

#[test]
fn regexp_literals_and_exec_match_the_reference() {
    // A literal is compiled by the `regexp` opcode, not by a call to the constructor.
    assert_eq!(eval("print(/ab+c/i.source, /ab+c/i.flags)"), "ab+c i\n");
    // `exec` reports the whole match, the groups, and where it found them.
    assert_eq!(
        eval(
            "var m = /(\\d+)-(\\d+)/.exec('x 12-34 y');\n\
             print([m[0], m[1], m[2], m.index, m.input].join(' '))"
        ),
        "12-34 12 34 2 x 12-34 y\n"
    );
    // A group that did not participate is `undefined`, not an empty string.
    assert_eq!(
        eval("print(/a(b)?c/.exec('ac')[1] === undefined)"),
        "true\n"
    );
    // `lastIndex` advances for `g` and resets when the match fails.
    assert_eq!(
        eval(
            "var r = /o/g;\n\
             print([r.test('foo'), r.lastIndex, r.test('foo'), r.lastIndex, r.test('foo'), r.lastIndex].join() )"
        ),
        "true,2,true,3,false,0\n"
    );
    // A quantified group takes its captures from the *last* iteration.
    assert_eq!(
        eval("print(/(z)((a+)?(b+)?(c))*/.exec('zaacbbbcac').join('|'))"),
        "zaacbbbcac|z|ac|a||c\n"
    );
}

#[test]
fn regexp_constructor_reads_the_flags_even_without_a_pattern() {
    // `RegExpCreate(undefined, flags)` empties the *pattern* only. Dropping the flags made
    // `new RegExp(x, 'g')` a non-global regexp, so a `replace` over it replaced once instead
    // of five times (test262 `replace/S15.5.4.11_A1_T17`).
    assert_eq!(eval("print(new RegExp(undefined, 'g').global)"), "true\n");
    assert_eq!(eval("print(RegExp(undefined, 'im').flags)"), "im\n");
    assert_eq!(
        eval("var x; print('asdf'.replace(new RegExp(x, 'g'), '1'))"),
        "1a1s1d1f1\n"
    );
    // `ToString(flags)` still runs, so an object there is observable.
    assert_eq!(
        eval("print(new RegExp(undefined, {toString(){return 'i'}}).flags)"),
        "i\n"
    );
    // With no flag argument the constructor is still the empty regexp.
    assert_eq!(
        eval("print(new RegExp().source, new RegExp().flags === '')"),
        "(?:) true\n"
    );
}

/// The `Name: message` a throw produces, without the stack — for assertions about *which*
/// error happened rather than how the trace reads.
fn thrown(source: &str) -> String {
    eval(&format!(
        "try {{ {source} }} catch (e) {{ print(e.name + ': ' + e.message) }}"
    ))
    .trim_end()
    .to_string()
}

#[test]
fn regexp_compile_repoints_the_object_in_place_and_leaves_it_intact_on_failure() {
    // Annex B B.2.4. `compile` is the only way to change what an *existing* regexp matches,
    // so the object identity has to survive — that is the whole reason it exists rather than
    // the program assigning a fresh regexp.
    assert_eq!(
        eval(
            "var re = /a/g, same = re, ret = re.compile('b+', 'gi');\n\
             print([ret === same, re === same, re.source, re.flags].join(' '))"
        ),
        "true true b+ gi\n"
    );
    assert_eq!(
        eval("var r = /a/g; r.compile('b'); print(r.test('b'))"),
        "true\n"
    );
    // Step 6 resets `lastIndex`, which is otherwise untouched by the recompile.
    assert_eq!(
        eval("var r = /a/g; r.lastIndex = 7; r.compile('c'); print(r.lastIndex)"),
        "0\n"
    );
    // A RegExp *pattern* is copied with its matcher and its own flags; passing flags beside
    // it is a `TypeError` rather than an override.
    assert_eq!(
        eval("var r = /a/; r.compile(/x/y); print(r.source + '|' + r.flags)"),
        "x|y\n"
    );
    assert_eq!(
        thrown("var r = /a/; r.compile(/x/y, 'g')"),
        "TypeError: flags must be undefined when the pattern is a RegExp"
    );
    // `undefined` is the empty pattern, not the text "undefined".
    assert_eq!(
        eval("var r = /a/; r.compile(undefined); print(r.source, r.flags === '')"),
        "(?:) true\n"
    );
    // A non-RegExp pattern goes through `ToString`, so the conversion runs script.
    assert_eq!(
        eval("var r = /a/; r.compile({toString(){return 'z'}}); print(r.source)"),
        "z\n"
    );
    // **The failure rule**: a pattern that does not compile throws and leaves the object
    // matching exactly what it matched before. Mutating the fields first and validating
    // after would pass every assertion above and fail only this one.
    assert_eq!(
        eval(
            "var r = /keep/;\n\
             try { r.compile('('); } catch (e) {}\n\
             print(r.source, r.flags === '', r.test('keep'))"
        ),
        "keep true true\n"
    );
    assert_eq!(
        thrown("var r = /a/; r.compile('a', 'zz')"),
        "SyntaxError: invalid regular expression flags"
    );
    // `RequireInternalSlot`, not `IsRegExp`: a `@@match`-only object is rejected, which is
    // where this part company with the constructor.
    assert_eq!(
        thrown("RegExp.prototype.compile.call({}, 'a')"),
        "TypeError: method called on a non-RegExp"
    );
    // The tail is an ordinary `Set`, so a `lastIndex` a script made non-writable makes the
    // call throw — after the pattern has already been swapped, as in the reference.
    assert_eq!(
        thrown(
            "var r = /q/;\n\
             Object.defineProperty(r, 'lastIndex', {value: 5, writable: false});\n\
             r.compile('w')"
        ),
        "TypeError: 'lastIndex' is read-only"
    );
}

#[test]
fn a_regexp_subclass_gets_its_own_prototype() {
    // `RegExpAlloc(new.target)` reads the prototype from `new.target`, so the `super()` of
    // a derived constructor fills in a *subclass* object rather than a plain `RegExp`. With
    // a fixed `%RegExp.prototype%` the instance had no subclass prototype at all, so
    // `class R extends RegExp { [Symbol.replace](){} }` never ran its own method.
    assert_eq!(
        eval(
            "class R extends RegExp{m(){return 1}} var r=new R('a'); print(Object.getPrototypeOf(r)===R.prototype, r instanceof R, typeof r.m)"
        ),
        "true true function\n"
    );
    assert_eq!(
        eval(
            "class R extends RegExp{[Symbol.replace](s,v){return 'D:'+v}} print('ab'.replaceAll(new R('b','g'), 'z'))"
        ),
        "D:z\n"
    );
    // A plain call has no `new.target` and so keeps `%RegExp.prototype%`.
    assert_eq!(
        eval("print(Object.getPrototypeOf(RegExp('a')) === RegExp.prototype)"),
        "true\n"
    );
    // …and the object still matches: the matcher is installed after allocation.
    assert_eq!(
        eval("print(new RegExp('a+').test('caaa'), /x/ instanceof RegExp)"),
        "true true\n"
    );
}

#[test]
fn string_normalize_produces_the_four_forms() {
    // The case test262 pins, and the one that separates the four forms: `NFKC` of a
    // long-s-with-dot-above and a dot below is a *single* code point, while `NFKD` is three.
    assert_eq!(
        value(r"'\u1E9B\u0323'.normalize('NFC')"),
        "\u{1E9B}\u{0323}"
    );
    assert_eq!(
        value(r"'\u1E9B\u0323'.normalize('NFD')"),
        "\u{017F}\u{0323}\u{0307}"
    );
    assert_eq!(value(r"'\u1E9B\u0323'.normalize('NFKC')"), "\u{1E69}");
    assert_eq!(
        value(r"'\u1E9B\u0323'.normalize('NFKD')"),
        "s\u{0323}\u{0307}"
    );
    // Composing, reordering marks by combining class, and Hangul as arithmetic.
    assert_eq!(value(r"'e\u0301'.normalize()"), "\u{00E9}");
    assert_eq!(
        value(r"'a\u0301\u0323'.normalize('NFC')"),
        "\u{1EA1}\u{0301}"
    );
    assert_eq!(value(r"'\u1100\u1161\u11A8'.normalize('NFC')"), "\u{AC01}");
    assert_eq!(
        value(r"'\uAC01'.normalize('NFD')"),
        "\u{1100}\u{1161}\u{11A8}"
    );
}

#[test]
fn string_normalize_defaults_to_nfc_and_reads_the_argument_as_to_string() {
    // The default is on the parameter, so it is the *value* that matters: an absent
    // argument and an explicit `undefined` are the same thing.
    assert_eq!(value(r"'e\u0301'.normalize()"), "\u{00E9}");
    assert_eq!(value(r"'e\u0301'.normalize(undefined)"), "\u{00E9}");
    // `ToString(form)`, so an object with a `toString` is a form like any other.
    assert_eq!(
        value(r"'e\u0301'.normalize({toString(){return 'NFD'}})"),
        "e\u{0301}"
    );
    // A boxed String receiver normalizes like the primitive it wraps.
    assert_eq!(value(r"new String('e\u0301').normalize('NFC')"), "\u{00E9}");
    assert_eq!(value(r"String.prototype.normalize.length"), "0");
    assert_eq!(value(r"String.prototype.normalize.name"), "normalize");
}

#[test]
fn string_normalize_rejects_what_the_spec_says_to_reject() {
    // The four spellings are exact: lowercase, a near-miss, and the empty string are all
    // RangeError rather than being folded to a synonym.
    for form in ["'nfc'", "'NFCC'", "''", "'NFKC '", "null", "0"] {
        assert_eq!(
            value(&format!(
                r"(function(){{try{{'a'.normalize({form});return 'no throw'}}catch(e){{return e.name}}}})()"
            )),
            "RangeError",
            "form {form}"
        );
    }
    // `ToString` of a Symbol is a TypeError, *before* any form check happens.
    assert_eq!(
        value(r"(function(){try{'a'.normalize(Symbol())}catch(e){return e.name}})()"),
        "TypeError"
    );
    // `RequireObjectCoercible`, so a null-ish receiver is a TypeError and never reaches the
    // form at all.
    assert_eq!(
        value(r"(function(){try{String.prototype.normalize.call(null)}catch(e){return e.name}})()"),
        "TypeError"
    );
    // The receiver is converted first, which is why this throws that object's error rather
    // than a RangeError about the form.
    assert_eq!(
        value(
            r"(function(){try{String.prototype.normalize.call({toString(){throw new Error('receiver')}}, 'bogus')}catch(e){return e.message}})()"
        ),
        "receiver"
    );
    // A native method, not a constructor.
    assert_eq!(
        value(r"(function(){try{new String.prototype.normalize()}catch(e){return e.name}})()"),
        "TypeError"
    );
}

#[test]
fn string_normalize_carries_an_unpaired_surrogate_through() {
    // A surrogate is not a code point, so it has no decomposition — every form leaves it
    // alone, and it still counts as one code unit afterwards.
    for form in ["NFC", "NFD", "NFKC", "NFKD"] {
        assert_eq!(
            value(&format!(r"('\uD800'.normalize('{form}')).length")),
            "1",
            "form {form}"
        );
        assert_eq!(
            value(&format!(r"('\uD800'.normalize('{form}')).charCodeAt(0)")),
            "55296",
            "form {form}"
        );
    }
    // And the text around it still normalizes.
    assert_eq!(
        value(r"('\uD800e\u0301'.normalize('NFC')).charCodeAt(1)"),
        "233"
    );
}

#[test]
fn string_well_formedness_answers_per_code_point() {
    // The predicate is about unpaired surrogates and nothing else.
    assert_eq!(value(r"'ab'.isWellFormed()"), "true");
    assert_eq!(value(r"'\uD800'.isWellFormed()"), "false");
    assert_eq!(value(r"'a\uDC00b'.isWellFormed()"), "false");
    // A valid pair is *not* two unpaired halves — the trap `to_units` would walk into.
    assert_eq!(value(r"'\uD83D\uDE00'.isWellFormed()"), "true");
    assert_eq!(value(r"'\u{1F600}'.isWellFormed()"), "true");

    // And the fixer replaces only the unpaired ones, leaving astral characters whole.
    assert_eq!(value(r"'a\uD800b'.toWellFormed().length"), "3");
    assert_eq!(value(r"'a\uD800b'.toWellFormed().charCodeAt(1)"), "65533");
    assert_eq!(
        value(r"'\uD83D\uDE00'.toWellFormed() === '\u{1F600}'"),
        "true"
    );
    assert_eq!(value(r"'\uD83D\uDE00\uD800'.toWellFormed().length"), "3");
    // Both are ordinary methods: no receiver brand check, no construction.
    assert_eq!(value(r"String.prototype.isWellFormed.call(123)"), "true");
    assert_eq!(value(r"String.prototype.toWellFormed.length"), "0");
    assert_eq!(
        value(r"(function(){try{new String.prototype.toWellFormed()}catch(e){return e.name}})()"),
        "TypeError"
    );
    assert_eq!(
        value(
            r"(function(){try{String.prototype.isWellFormed.call(null)}catch(e){return e.name}})()"
        ),
        "TypeError"
    );
}

#[test]
fn string_pad_truncates_the_filler_at_a_code_unit_boundary() {
    // The filler is cut by *code units*, so half a surrogate pair is a legal result: the
    // reference leaves a lone high surrogate where the padding stops mid-pair. Cutting
    // through `String::from_utf16_lossy` turned that into U+FFFD instead.
    assert_eq!(
        value(r"'abc'.padStart(6, '\uD83D\uDCA9').charCodeAt(2)"),
        "55357"
    );
    assert_eq!(
        value(r"'abc'.padEnd(6, '\uD83D\uDCA9').charCodeAt(3)"),
        "55357"
    );
    // A filler that fits arrives whole, so the pair is intact when nothing is cut.
    assert_eq!(
        value(r"'a'.padStart(3, '\uD83D\uDCA9').charCodeAt(1)"),
        "56489"
    );
    // The receiver keeps its own units too: a lone surrogate in it is not replaced.
    assert_eq!(value(r"'\uD800'.padStart(3, 'x').charCodeAt(2)"), "55296");
}

#[test]
fn string_pad_follows_the_specified_conversion_order() {
    // Only `maxLength` is required, so `length` is 1 and not 2.
    assert_eq!(value(r"String.prototype.padStart.length"), "1");
    assert_eq!(value(r"String.prototype.padEnd.length"), "1");
    // `ToLength(maxLength)`: an object argument contributes through `valueOf`, and a NaN
    // (which is what a bare object gives) clamps to zero rather than padding.
    assert_eq!(
        value(r"'abc'.padStart({valueOf(){return 6}}, '*').length"),
        "6"
    );
    assert_eq!(value(r"'abc'.padStart({}, '*')"), "abc");
    // `ToString(fillString)`, which refuses a Symbol — `to_js_string` would have padded
    // with the text `"Symbol()"`.
    assert_eq!(
        value(r"(function(){try{'abc'.padStart(6, Symbol())}catch(e){return e.name}})()"),
        "TypeError"
    );
}

#[test]
fn an_element_accessor_is_not_shadowed_by_a_store() {
    // An accessor for an array index lives in the property table while the element slot is
    // a hole. The dense store path wrote the vector directly and so replaced the accessor
    // with a plain data property: the setter never ran and the getter was gone.
    let setup = r"var a=[];Object.defineProperty(a,'0',{get(){return 7},set(v){this.hit=v}});";
    // A literal index, a computed one and `Reflect.set` each reach the store differently.
    assert_eq!(
        value(&format!(r"{setup}a[0]=13;a[0]+':'+a.hit")),
        "7:13",
        "literal index"
    );
    assert_eq!(
        value(&format!(r"{setup}var i=0;a[i]=13;a[0]+':'+a.hit")),
        "7:13",
        "computed index"
    );
    assert_eq!(
        value(&format!(r"{setup}Reflect.set(a,'0',13);a[0]+':'+a.hit")),
        "7:13",
        "Reflect.set"
    );
}

#[test]
fn a_read_only_element_survives_a_store() {
    // `writable: false` is enough to refuse a store; `element_is_locked` asking for
    // "non-writable *and* non-configurable" let a writable=false element be overwritten.
    assert_eq!(
        value(r"var a=[1];Object.defineProperty(a,'0',{writable:false});a[0]=5;a[0]"),
        "1"
    );
    assert_eq!(
        value(
            r"(function(){'use strict';var a=[1];Object.defineProperty(a,'0',{writable:false});try{a[0]=5}catch(e){return e.name}})()"
        ),
        "TypeError"
    );
    // An array with no element descriptors still stores normally: the new flag is a
    // "this array needs the slow path" marker, not a global switch.
    assert_eq!(value(r"var a=[1,2,3];a[0]=9;a[0]"), "9");
    assert_eq!(value(r"var a=[];a[0]=1;a[1]=2;a.length"), "2");
}

#[test]
fn string_methods_dispatch_to_the_regexp_symbol_methods() {
    // `replace`, `split`, `search` and `match` reach the pattern through
    // `Symbol.replace` and friends, so a `RegExp` decides what they mean.
    assert_eq!(eval("print('a1b2c3'.replace(/\\d/g, '#'))"), "a#b#c#\n");
    assert_eq!(
        eval("print('a1b2c3'.replace(/(\\d)/g, '[$1]'))"),
        "a[1]b[2]c[3]\n"
    );
    assert_eq!(
        eval("print('a1b2'.replace(/\\d/g, function (m) { return '<' + m + '>' }))"),
        "a<1>b<2>\n"
    );
    assert_eq!(eval("print('a,b;c'.split(/[,;]/).join('|'))"), "a|b|c\n");
    assert_eq!(eval("print('abcabc'.search(/b/))"), "1\n");
    assert_eq!(eval("print('xabcx'.match(/b/).index)"), "2\n");
    assert_eq!(eval("print('aXbXc'.match(/X/g).join('-'))"), "X-X\n");
    // A dollar in the replacement template refers to a group, and `$&` to the match.
    assert_eq!(eval("print('ab'.replace(/b/, '[$&]'))"), "a[b]\n");
    assert_eq!(eval("print('ab'.replace(/b/, '$1'))"), "a$1\n");
}

#[test]
fn string_replace_all_replaces_every_match() {
    assert_eq!(eval("print('abcabc'.replaceAll('a', 'X'))"), "XbcXbc\n");
    // Matches do not overlap: the scan resumes at the end of what it replaced, so `aa`
    // in `aaa` leaves a third `a` behind.
    assert_eq!(eval("print('aaa'.replaceAll('aa', 'b'))"), "ba\n");
    // An empty pattern matches at every code *unit* — one before the first character, one
    // between each pair, one after the last — so a surrogate pair is split in two.
    assert_eq!(eval("print('abc'.replaceAll('', '-'))"), "-a-b-c-\n");
    assert_eq!(
        eval("print('\\u{1F431}'.replaceAll('', '-').length)"),
        "5\n"
    );
    assert_eq!(
        eval("print('\\u{1F431}'.replaceAll('', '-').charCodeAt(1))"),
        "55357\n"
    );
    // Nothing to replace: the receiver is handed back, and no template is expanded.
    assert_eq!(eval("print('abc'.replaceAll('x', '$&'))"), "abc\n");
    // `undefined` is the six-letter word, exactly as it is for `replace`.
    assert_eq!(
        eval("print('undefined'.replaceAll(undefined, '').length)"),
        "0\n"
    );
    // A non-string search value is converted, and so is a boxed receiver.
    assert_eq!(eval("print('a1b1'.replaceAll(1, '-'))"), "a-b-\n");
    assert_eq!(
        eval("print(String.prototype.replaceAll.call(new String('ab'), 'a', '-'))"),
        "-b\n"
    );
    assert_eq!(
        eval("print(String.prototype.replaceAll.length, String.prototype.replaceAll.name)"),
        "2 replaceAll\n"
    );
    assert!(throws("String.prototype.replaceAll.call(null, 'a', 'b')").starts_with("TypeError"));
}

#[test]
fn string_replace_all_refuses_a_regexp_without_the_g_flag() {
    // The one rule that separates `replaceAll` from `replace`. It is checked before
    // anything is converted, which is why neither the receiver nor the replacement value
    // gets a chance to be observed here.
    assert_eq!(
        eval("try{'abc'.replaceAll(/b/, 'x')}catch(e){print(e.name)}"),
        "TypeError\n"
    );
    assert_eq!(
        eval(
            "var n=0; try{'abc'.replaceAll(/b/, {toString(){n++;return 'x'}})}catch(e){} print(n)"
        ),
        "0\n"
    );
    assert_eq!(
        eval(
            "try{String.prototype.replaceAll.call({toString(){throw 'receiver'}}, /b/, 'y')}catch(e){print(e.name)}"
        ),
        "TypeError\n"
    );
    assert_eq!(eval("print('abcb'.replaceAll(/b/g, 'x'))"), "axcx\n");
    // `IsRegExp` asks `@@match`, so a `RegExp` can opt out and a plain object can opt in —
    // reading the internal slot instead would answer both of these the wrong way round.
    assert_eq!(
        eval(
            "var o={toString(){return 'b'}}; o[Symbol.match]=false; print('abc'.replaceAll(o, 'x'))"
        ),
        "axc\n"
    );
    assert_eq!(
        eval("var r=/b/; r[Symbol.match]=false; print('abc'.replaceAll(r, 'x'))"),
        "axc\n"
    );
    assert_eq!(
        eval(
            "var o={toString(){return 'b'}}; o[Symbol.match]=true; try{'abc'.replaceAll(o, 'x')}catch(e){print(e.name)}"
        ),
        "TypeError\n"
    );
    // A regexp without its `flags` property is a conversion failure, not a missing `g`.
    assert_eq!(
        eval("var r=/b/; delete r.flags; try{'abc'.replaceAll(r, 'x')}catch(e){print(e.name)}"),
        "TypeError\n"
    );
}

#[test]
fn string_replace_and_replace_all_hand_the_pattern_to_symbol_replace() {
    // Step 2c: `GetMethod(searchValue, @@replace)`, called with the receiver *unconverted*
    // and exactly two arguments whether or not the caller passed them.
    assert_eq!(
        eval(
            "var sv={}; sv[Symbol.replace]=function(s,r){return 'D:'+s+':'+r}; print('abc'.replace(sv,'z'), 'abc'.replaceAll(sv,'z'))"
        ),
        "D:abc:z D:abc:z\n"
    );
    assert_eq!(
        eval(
            "var sv={}; sv[Symbol.replace]=function(s,r){return r===undefined}; print('abc'.replace(sv))"
        ),
        "true\n"
    );
    // The dispatch comes before `ToString(this)`: a receiver whose `toString` throws never
    // runs when the pattern answers by itself.
    assert_eq!(
        eval(
            "var sv={}; sv[Symbol.replace]=function(){return 'ok'}; print(String.prototype.replaceAll.call({toString(){throw 'receiver'}}, sv, 'x'))"
        ),
        "ok\n"
    );
    // For a real regexp the loop lives in `RegExp.prototype[Symbol.replace]`, which is what
    // makes a global pattern replace every match.
    assert_eq!(
        eval("print('a1b2'.replaceAll(/\\d/g, '<$&>'))"),
        "a<1>b<2>\n"
    );
}

#[test]
fn string_replace_and_replace_all_expand_the_same_dollar_sequences() {
    // `$&`, `` $` `` and `$'` need only the match, so a string pattern expands them.
    assert_eq!(eval("print('abc'.replace('b', '[$&]'))"), "a[b]c\n");
    assert_eq!(eval("print('abc'.replace('b', '[$`]'))"), "a[a]c\n");
    assert_eq!(eval(r#"print('abc'.replace('b', "[$']"))"#), "a[c]c\n");
    assert_eq!(eval("print('abc'.replace('b', '[$$]'))"), "a[$]c\n");
    assert_eq!(
        eval(r#"print('abcabc'.replaceAll('b', "[$`|$']"))"#),
        "a[a|cabc]ca[abca|c]c\n"
    );
    // A string pattern has no capture groups, so `$1`, `$0` and `$<name>` name nothing and
    // are *literal*. `$<` with no `>` after it is literal for the same reason.
    assert_eq!(
        eval("print('abc'.replace('b', '[$1|$0|$<x>|$<]'))"),
        "a[$1|$0|$<x>|$<]c\n"
    );
    assert_eq!(eval("print('abc'.replaceAll('b', '$12'))"), "a$12c\n");
    // The regexp path shares the expansion, so the group rules are the regexp ones: a
    // non-participating group is empty, `$nn` falls back to `$n` plus a literal digit, and a
    // name the pattern does not have is empty — but only when it has names at all.
    assert_eq!(
        eval("print('abc'.replaceAll(/(b)/g, '[$1|$2|$10]'))"),
        "a[b|$2|b0]c\n"
    );
    assert_eq!(
        eval("print('abc'.replace(/(?<m>b)/, '[$<m>|$<zz>|$<>]'))"),
        "a[b||]c\n"
    );
    assert_eq!(eval("print('abc'.replace(/b/, '[$<m>]'))"), "a[$<m>]c\n");
    // `$-` (anything else after the dollar) is the dollar itself.
    assert_eq!(
        eval("print('abc'.replace('b', '[$-|$|$$$]'))"),
        "a[$-|$|$$]c\n"
    );
}

#[test]
fn string_replace_calls_a_function_replacement_once_per_match() {
    // The arguments are the match, its offset in **code units** and the whole string — and
    // the empty pattern gives four of them for a three-character receiver.
    assert_eq!(
        eval(
            "var log=[]; print('abc'.replaceAll('', function(m,i,s){log.push(m+':'+i+':'+s);return '|'})); print(log.join(' '))"
        ),
        "|a|b|c|\n:0:abc :1:abc :2:abc :3:abc\n"
    );
    // `replace` loops once. The offset is a code unit index, not a character index.
    assert_eq!(
        eval("var n=0; 'aaa'.replace('a', function(m,i){n++; return i}); print(n)"),
        "1\n"
    );
    assert_eq!(
        eval("print('\\u{1F431}x'.replace('x', function(m,i){return i}).length)"),
        "3\n"
    );
    // A function's result is used as it is: no `$` expansion on the way out.
    assert_eq!(
        eval("print('abc'.replace('b', function(){return '$&'}))"),
        "a$&c\n"
    );
    // A non-callable replacement is converted exactly once, whether or not anything matches.
    assert_eq!(
        eval("var n=0; 'abc'.replace('x', {toString(){n++;return 'y'}}); print(n)"),
        "1\n"
    );
    assert_eq!(
        eval("var n=0; 'abcabc'.replaceAll('b', {toString(){n++;return '-'}}); print(n)"),
        "1\n"
    );
    // The receiver of the callback is `undefined`, so a sloppy function sees the global.
    assert_eq!(
        eval("print('ab'.replaceAll('b', function(){return typeof this}))"),
        "aobject\n"
    );
}

#[test]
fn regexp_escape_escapes_only_what_has_to_be() {
    // `RegExp.escape` is a *minimal* escaping: a character that is already literal in a
    // pattern is copied through. So the rule is not "escape everything", and a test that
    // only checks the escaping cases would pass on an implementation that over-escapes.
    //
    // Expectation provenance differs from the rest of this file, deliberately: these were
    // checked against V8 as well as read off the spec, because the reference `qjs`
    // disagrees with both here. See `regexp_escape_keeps_controls_literal` below.
    assert_eq!(value(r"RegExp.escape('abc')"), r"\x61bc");
    assert_eq!(value(r"RegExp.escape('a b')"), r"\x61\x20b");
    assert_eq!(value(r"RegExp.escape('')"), "");
    // Syntax characters and the solidus get a backslash.
    assert_eq!(
        value(r"RegExp.escape('^$|?*+()[]{}.\\/')"),
        r"\^\$\|\?\*\+\(\)\[\]\{\}\.\\\/"
    );
    // Non-ASCII letters are already literal.
    assert_eq!(value(r"RegExp.escape('中')"), "中");
    assert_eq!(value(r"RegExp.escape('Привет')"), "Привет");
    // The control escapes that have a short spelling keep it.
    assert_eq!(value(r"RegExp.escape('\t\n\v\f\r')"), r"\t\n\v\f\r");
    // Whitespace and line terminators have no short spelling, so they get `\x`/`\u`.
    assert_eq!(value(r"RegExp.escape('\u00a0')"), r"\xa0");
    assert_eq!(value(r"RegExp.escape('a\u2028')"), r"\x61\u2028");
    // `$` is escaped, `_` is not — the two that read like they belong to a group.
    assert_eq!(value(r"RegExp.escape('_')"), "_");
}

#[test]
fn regexp_escape_hex_escapes_a_leading_digit() {
    // Only the *first* character gets this treatment: `"1"` after a `\0` or `\c` would
    // otherwise be read as part of the preceding escape rather than as a digit.
    assert_eq!(value(r"RegExp.escape('1')"), r"\x31");
    assert_eq!(value(r"RegExp.escape('1a')"), r"\x31a");
    assert_eq!(value(r"RegExp.escape('a1')"), r"\x611");
    assert_eq!(value(r"RegExp.escape('.1')"), r"\.1");
    // A leading letter is hex-escaped for the same reason (`\cX`), so `_` and non-ASCII
    // are the only leading characters that survive untouched.
    assert_eq!(value(r"RegExp.escape('_1')"), "_1");
}

#[test]
fn regexp_escape_keeps_controls_literal() {
    // The reference `qjs` escapes every control character and DEL (`\x00`, and a
    // backslash before DEL). The spec's `EncodeForRegExpEscape` lists exactly which code
    // points are escaped — syntax characters, `/`, five control escapes, a fixed
    // punctuator set, whitespace, line terminators and lone surrogates — and a control
    // character such as NUL is in none of them. V8 agrees with the spec, so the reference
    // is the one that is wrong, and this asserts the spec rather than the reference.
    assert_eq!(value(r"RegExp.escape('\u0000').charCodeAt(0)"), "0");
    assert_eq!(value(r"RegExp.escape('\u0001').length"), "1");
    assert_eq!(value(r"RegExp.escape('\u007f').charCodeAt(0)"), "127");
    // And the result is still a usable literal pattern, which is the point of the rule.
    assert_eq!(
        value(r"new RegExp(RegExp.escape('\u0001')).test('\u0001')"),
        "true"
    );
}

#[test]
fn regexp_escape_escapes_lone_surrogates() {
    // A lone surrogate is one of the code points `EncodeForRegExpEscape` escapes, because
    // it cannot appear literally in a `u`-mode pattern and has no single-code-point
    // spelling. Built from `fromCharCode` so the string really holds one.
    assert_eq!(
        value(
            r"(function(){var e=RegExp.escape(String.fromCharCode(0xD800));return e+'|'+e.length})()"
        ),
        r"\ud800|6"
    );
    assert_eq!(
        value(r"RegExp.escape('a'+String.fromCharCode(0xDC00)+'b')"),
        r"\x61\udc00b"
    );
    // A *valid* pair is one astral code point, so it is not escaped at all.
    assert_eq!(value(r"RegExp.escape('\u{1F600}')"), "\u{1F600}");
}

#[test]
fn regexp_escape_escapes_surrogate_literals() {
    // This is the case that used to fail for a reason outside the regexp engine: a
    // `\\uXXXX` *literal* lost its unpaired surrogate in the lexer. Now that the lexer
    // produces a `Wtf8`, the escape logic and the literal agree, which is what
    // `escaped-surrogates.js` in test262 checks.
    assert_eq!(value(r"RegExp.escape('\uD800')"), r"\ud800");
    assert_eq!(value(r"RegExp.escape('\uD870\uD871')"), r"\ud870\ud871");
    // A *valid* pair is one astral code point, so it is not escaped at all — and that must
    // still hold now that literals carry surrogates.
    assert_eq!(value(r"RegExp.escape('\u{1F600}')"), "\u{1F600}");
    // A lone surrogate in a literal is the same string `fromCharCode` builds.
    assert_eq!(value(r"String.fromCharCode(0xD800) === '\uD800'"), "true");
}

#[test]
fn regexp_escape_rejects_non_strings() {
    // Not `ToString`: the spec makes a non-string a `TypeError` rather than coercing it.
    for source in [
        r"RegExp.escape(1)",
        r"RegExp.escape()",
        r"RegExp.escape(null)",
        r"RegExp.escape(Symbol())",
        r"RegExp.escape({toString:function(){return 'a'}})",
    ] {
        assert!(
            throws(source).contains("TypeError"),
            "{source} should throw a TypeError, got {:?}",
            throws(source)
        );
    }
}

#[test]
fn regexp_escape_has_the_function_shape_of_a_static() {
    assert_eq!(value(r"typeof RegExp.escape"), "function");
    assert_eq!(value(r"RegExp.escape.length"), "1");
    assert_eq!(value(r"RegExp.escape.name"), "escape");
    // Writable, non-enumerable, configurable — the shape every built-in static has.
    assert_eq!(
        value(
            r"(function(){var d=Object.getOwnPropertyDescriptor(RegExp,'escape');               return [d.writable,d.enumerable,d.configurable].join()})()"
        ),
        "true,false,true"
    );
    // A method, not a constructor.
    assert!(throws(r"new RegExp.escape('a')").contains("TypeError"));
}

#[test]
fn regexp_escape_output_is_a_valid_pattern() {
    // The whole contract: the escaped text matches the original literally, including for
    // strings made of escapes-looking punctuation.
    assert_eq!(
        value(r"new RegExp(RegExp.escape('a.b*c')).test('a.b*c')"),
        "true"
    );
    assert_eq!(
        value(r"new RegExp('^' + RegExp.escape('1+1=2') + '$').test('1+1=2')"),
        "true"
    );
    assert_eq!(
        value(r"new RegExp('^' + RegExp.escape('a\\d') + '$').test('a\\d')"),
        "true"
    );
}

#[test]
fn regexp_v_mode_matches_emoji_sequences() {
    // A property *of strings* is a different kind of thing from `\p{L}`: its members are
    // code point *sequences*, so it is the only place in the engine where a set matches
    // more than one character. Both spellings — bare and inside a class — have to work.
    assert_eq!(value(r"/\p{Basic_Emoji}/v.test('\u{231A}')"), "true");
    assert_eq!(value(r"/[\p{Basic_Emoji}]/v.test('\u{231A}')"), "true");
    // A one-code-point member (from a range in the data) and a two-code-point one, which is
    // the distinction the table generator has to get right.
    assert_eq!(
        value(r"/\p{Basic_Emoji}/v.test('\u{00A9}\u{FE0F}')"),
        "true"
    );
    // One sequence per kind: keycap, flag, modifier, tag, ZWJ.
    assert_eq!(
        value(r"/\p{Emoji_Keycap_Sequence}/v.test('#\u{FE0F}\u{20E3}')"),
        "true"
    );
    assert_eq!(
        value(r"/\p{RGI_Emoji_Flag_Sequence}/v.test('\u{1F1E8}\u{1F1F3}')"),
        "true"
    );
    assert_eq!(
        value(r"/\p{RGI_Emoji_Modifier_Sequence}/v.test('\u{1F44D}\u{1F3FD}')"),
        "true"
    );
    // `RGI_Emoji` is the union of the six, so a member of any of them is a member of it.
    assert_eq!(value(r"/\p{RGI_Emoji}/v.test('\u{231A}')"), "true");
    assert_eq!(
        value(r"/\p{RGI_Emoji}/v.test('\u{1F1E8}\u{1F1F3}')"),
        "true"
    );
    assert_eq!(value(r"/\p{RGI_Emoji}/v.test('x')"), "false");
    // The whole match is the whole sequence, which is what makes this usable in `replace`.
    assert_eq!(
        value(r"'\u{1F1E8}\u{1F1F3}'.replace(/\p{RGI_Emoji_Flag_Sequence}/v, 'flag')"),
        "flag"
    );
    assert_eq!(
        value(r"'a\u{1F1E8}\u{1F1F3}b'.replace(/\p{RGI_Emoji_Flag_Sequence}/v, '-')"),
        "a-b"
    );
}

#[test]
fn regexp_v_mode_rejects_what_the_grammar_rejects() {
    // Three separate early errors, all about the same fact: a property of strings has no
    // sensible complement, and it is not available without `v`.
    for source in [
        r"new RegExp('\\p{Basic_Emoji}', 'u')",
        r"new RegExp('\\P{Basic_Emoji}', 'v')",
        r"new RegExp('[^\\p{Basic_Emoji}]', 'v')",
    ] {
        assert!(
            throws(source).contains("SyntaxError"),
            "{source} should be a SyntaxError, got {:?}",
            throws(source)
        );
    }
    // Without `u` or `v` there is no `\p` at all: Annex B makes it the identity escape for
    // `p`, so the pattern is legal and means the literal text. That is a different rule
    // from the three above and reads like a bug if it is not stated.
    // `\p` becomes `p`, so the pattern is the literal text `p{RGI_Emoji}` — which is why
    // it matches a string that contains that, and `.source` still shows the escape as
    // written because `.source` reports the original text rather than the cooked pattern.
    assert_eq!(
        value(r"new RegExp('\\p{RGI_Emoji}', '').test('p{RGI_Emoji}')"),
        "true"
    );
    assert_eq!(
        value(r"new RegExp('\\p{RGI_Emoji}', '').source"),
        r"\p{RGI_Emoji}"
    );
}

#[test]
fn string_literals_keep_unpaired_surrogates() {
    // A JS string is a sequence of UTF-16 code units, and that sequence may contain an
    // unpaired surrogate. The lexer used to build string literals in a Rust `String`, which
    // cannot hold one, so `"\uD800"` arrived as U+FFFD. The value has to survive from the
    // lexer through the AST, the constant pool and the runtime, so these assertions cover
    // each observable consequence rather than just the code unit.
    assert_eq!(value(r"'\uD800'.charCodeAt(0)"), "55296");
    assert_eq!(value(r"'\uD800'.length"), "1");
    assert_eq!(value(r"'a\uDC00b'.charCodeAt(1)"), "56320");
    // Writing a pair or the astral code point directly are the same string, which is the
    // canonical-form rule the WTF-8 representation has to preserve.
    assert_eq!(value(r"'\uD83D\uDE00' === '\u{1F600}'"), "true");
    assert_eq!(value(r"'\uD83D\uDE00'.length"), "2");
    assert_eq!(value(r"'\u{1F600}'.charCodeAt(0)"), "55357");
    // A high half followed by a high half is two lone surrogates, not a pair.
    assert_eq!(value(r"'\uD800\uD800'.length"), "2");
    assert_eq!(value(r"'\uD800\uD800'.charCodeAt(1)"), "55296");
}

#[test]
fn unpaired_surrogates_reach_the_places_a_string_reaches() {
    // The bug was in the lexer, so the symptom showed up everywhere a literal is used. These
    // are the distinct paths a literal takes: a constant, a property key, a template, a
    // comparison, and a regular expression built from it.
    assert_eq!(value(r"var a = '\uD800'; a.charCodeAt(0)"), "55296");
    assert_eq!(value(r"var o = {}; o['\uD800'] = 1; o['\uD800']"), "1");
    assert_eq!(value(r"`\uD800`.charCodeAt(0)"), "55296");
    assert_eq!(value(r"'\uD800' == '\uD800'"), "true");
    assert_eq!(value(r"'\uD800' === String.fromCharCode(0xD800)"), "true");
    // A property key with a surrogate is distinct from the escaped spelling.
    assert_eq!(
        value(r"var o = {'\uD800': 1}; Object.keys(o)[0].charCodeAt(0)"),
        "55296"
    );
    // `new RegExp` from a literal that holds one: in `u` mode a lone surrogate in a *pattern*
    // is still a syntax error, so this goes through the `\uXXXX` identity escape.
    assert_eq!(value(r"/(?:)/.source.length"), "4");
    // `JSON.stringify` escapes it rather than emitting invalid UTF-8.
    assert_eq!(value(r"JSON.stringify('\uD800')"), r#""\ud800""#);
}

#[test]
fn string_match_search_and_matchall_go_through_the_regexp() {
    // These three used to have string fast paths that searched for the pattern *literally*,
    // so `"."`, `"["` and `"\\d"` silently matched the wrong thing instead of being a
    // pattern. §22.2.6.8–10 says the string methods create a `RegExp` and dispatch to it,
    // and every expectation below was read off the reference implementation.
    assert_eq!(value(r#""a.b".match(".").index"#), "0");
    assert_eq!(value(r#"JSON.stringify("a.b".match("."))"#), r#"["a"]"#);
    assert_eq!(value(r#"JSON.stringify("ab".match("z"))"#), "null");
    assert_eq!(value(r#""a.b".search(".")"#), "0");
    assert_eq!(value(r#""abc".search("z")"#), "-1");
    // `RegExpCreate(undefined, "")` is the *empty* pattern, not "the string undefined".
    assert_eq!(value(r#"JSON.stringify("abc".match())"#), r#"[""]"#);
    assert_eq!(value(r#""abc".search()"#), "0");
    assert_eq!(value(r#"JSON.stringify([..."ab".matchAll()].length)"#), "3");
    // A string pattern is a pattern here too, and `matchAll` forces the `g` flag on it.
    assert_eq!(
        value(r#"JSON.stringify([..."a1b2".matchAll("\\d")].map(m => m[0]))"#),
        r#"["1","2"]"#
    );
    // An unclosed class is reported by the *regexp compiler* now rather than matching `"["`.
    assert_eq!(
        throws(r#" "ab".match("[") "#).split(':').next().unwrap(),
        "SyntaxError"
    );
    // …but by the regexp compiler, not by the regexp *checker*: `String.prototype.matchAll`
    // insists on `g` before it ever looks at `@@matchAll`.
    assert_eq!(
        throws(r#"[..."a1".matchAll(/\d/)]"#)
            .lines()
            .next()
            .unwrap(),
        "TypeError: regexp must have the 'g' flag"
    );
}

#[test]
fn symbol_match_all_builds_a_lazy_iterator() {
    // The property itself: `{ value, writable: true, enumerable: false, configurable: true }`
    // — the enumerable bit is why `for (const f in /x/)` does not list it.
    assert_eq!(value("RegExp.prototype[Symbol.matchAll].length"), "1");
    assert_eq!(
        value("RegExp.prototype[Symbol.matchAll].name"),
        "[Symbol.matchAll]"
    );
    assert_eq!(
        value(
            "var d = Object.getOwnPropertyDescriptor(RegExp.prototype, Symbol.matchAll); \
             [typeof d.value, d.writable, d.enumerable, d.configurable].join()"
        ),
        "function,true,false,true"
    );
    assert_eq!(
        value(r#"Object.prototype.toString.call(/\d/g[Symbol.matchAll]("a"))"#),
        "[object RegExp String Iterator]"
    );
    // `[@@matchAll]` accepts a non-global pattern and yields exactly one match; it is
    // `String.prototype.matchAll` that requires `g`, not the symbol method.
    assert_eq!(
        value(r#"JSON.stringify([.../\d/[Symbol.matchAll]("a1b2")].map(m => m[0]))"#),
        r#"["1"]"#
    );
    // Once done, an iterator stays done rather than restarting.
    assert_eq!(
        value("var it = /\\d/g[Symbol.matchAll]('a1'); it.next(); it.next(); it.next().done"),
        "true"
    );
    // `lastIndex` is read once at creation and copied onto the clone, so resetting the
    // original afterwards changes nothing. This is `this-lastindex-cached.js`.
    assert_eq!(
        value(
            "var r = /./g; r.lastIndex = { valueOf() { return 2; } }; \
             var it = r[Symbol.matchAll]('abcd'); r.lastIndex = 0; \
             JSON.stringify([...it].map(m => m.index))"
        ),
        "[2,3]"
    );
}

#[test]
fn an_empty_match_advances_by_a_code_point_under_u() {
    // The stride is one *code unit* by default and one *code point* under `u`, which is the
    // difference between stepping through an astral pair and stopping inside it. Both were
    // read off the reference; getting this wrong makes `[...str.matchAll(/(?:)/gu)]` loop or
    // report an index in the middle of a surrogate pair.
    assert_eq!(
        value(
            "var it = /(?:)/gu[Symbol.matchAll]('\\u{1F431}\\u{1F431}'); \
             JSON.stringify([...it].map(m => m.index))"
        ),
        "[0,2,4]"
    );
    assert_eq!(
        value(
            "var it = /(?:)/g[Symbol.matchAll]('ab'); \
             JSON.stringify([...it].map(m => m.index))"
        ),
        "[0,1,2]"
    );
}

#[test]
fn regexp_flags_are_read_through_the_property_not_the_slot() {
    // §22.2.4.8 builds the flag string from `Get(R, name)`, one observable read per flag.
    // Reading the internal slots instead looks equivalent and is not: `@@match` derives
    // `global` from this string, so a regexp whose `global` property was redefined must
    // follow the property. These expectations were read off the reference.
    assert_eq!(value("/a/dgimsuy.flags"), "dgimsuy");
    assert_eq!(value("/a/v.flags"), "v");
    assert_eq!(
        value("[/a/v.unicodeSets, /a/u.unicodeSets].join()"),
        "true,false"
    );
    // A redefined `global` wins over the slot: the regexp matches once, not globally.
    assert_eq!(
        value(
            "var r = /b/g; Object.defineProperty(r, 'global', { value: false }); \
             r[Symbol.match]('abc') + '|' + r.lastIndex"
        ),
        "b|2"
    );
    // …and a throwing getter is reached rather than bypassed.
    assert_eq!(
        value(
            "var r = /./; \
             Object.defineProperty(r, 'global', { get() { throw new Error('x'); } }); \
             try { RegExp.prototype[Symbol.match].call(r); 'no throw' } \
             catch (e) { e.message }"
        ),
        "x"
    );
}

#[test]
fn the_regexp_constructor_asks_is_regexp_before_reading_source() {
    // §22.2.3.1 step 2 is `IsRegExp(pattern)`, which runs the `@@match` getter. Probing the
    // internal slot instead made a plain object with a throwing `@@match` be treated as a
    // string pattern — the reason `@@matchAll`'s species-constructor path never threw.
    assert_eq!(
        value(
            "var o = { get [Symbol.match]() { throw new Error('boom'); } }; \
             try { new RegExp(o, ''); 'no throw' } catch (e) { e.message }"
        ),
        "boom"
    );
    // A genuine regexp still copies, and `flags` is taken from the property.
    assert_eq!(value("new RegExp(/ab/gi).flags"), "gi");
    assert_eq!(value("new RegExp(/ab/gi).source"), "ab");
    assert_eq!(value("new RegExp(/ab/g, 'i').flags"), "i");
}

#[test]
fn the_iterator_rejects_an_object_that_merely_inherits_its_slots() {
    // §22.2.9.2.1 step 3 wants the slots to be *own*. `Object.create(iterator)` inherits
    // every one of them, so without the own-property check it would happily walk the
    // original's state and answer `{done: false}`.
    assert_eq!(
        value(
            "var it = /./[Symbol.matchAll](''); \
             try { Object.create(it).next(); 'no throw' } catch (e) { e.name }"
        ),
        "TypeError"
    );
    // The iteration itself does not leak its state as enumerable properties.
    assert_eq!(
        value("JSON.stringify(Object.keys(/./[Symbol.matchAll]('')))"),
        "[]"
    );
}

#[test]
fn a_global_match_keeps_the_code_units_it_matched() {
    // `ToString(result[0])` must not go through the lossy `String` path: without `u`, `.`
    // matches one *code unit*, so each match can be half a surrogate pair. Flattening
    // turned both halves into U+FFFD, which no test262 case noticed because they all
    // compare `length` or `===` against a string built the same way.
    assert_eq!(
        value(r#"JSON.stringify("𠮷".match(/./g).map(c => c.charCodeAt(0)))"#),
        "[55362,57271]"
    );
    assert_eq!(
        value(r#"JSON.stringify("𠮷a".match(/./gu))"#),
        r#"["𠮷","a"]"#
    );
}

#[test]
fn regexp_flags_change_meaning() {
    assert_eq!(eval("print(/^b/m.test('a\\nb'))"), "true\n");
    assert_eq!(eval("print(/a.c/s.test('a\\nc'))"), "true\n");
    assert_eq!(eval("print(/abc/i.test('AbC'))"), "true\n");
    // `y` refuses to search forward from `lastIndex`.
    assert_eq!(
        eval("var r = /b/y; r.lastIndex = 0; print(r.test('abc'))"),
        "false\n"
    );
    // An invalid pattern or flag is a SyntaxError, as it is in the reference.
    assert_eq!(
        throws("new RegExp('a', 'bad')"),
        "SyntaxError: invalid regular expression flags\n    at RegExp (native)\n    \
         at <eval> (<input>:1:11)"
    );
    assert_eq!(
        throws("new RegExp('(')"),
        "SyntaxError: expecting ')'\n    at RegExp (native)\n    at <eval> (<input>:1:11)"
    );
}

#[test]
fn using_disposes_in_reverse_order() {
    // The resources go out in reverse, and the body's own work happens first.
    assert_eq!(
        eval(
            "var log = [];\n\
             function f() {\n\
                 using a = { [Symbol.dispose]() { log.push('a') } };\n\
                 using b = { [Symbol.dispose]() { log.push('b') } };\n\
                 log.push('body');\n\
             }\n\
             f(); print(log.join())"
        ),
        "body,b,a\n"
    );
    // A `return` still disposes, because the region is a cleanup on every exit.
    assert_eq!(
        eval(
            "var log = [];\n\
             function f() { using a = { [Symbol.dispose]() { log.push('a') } }; return 7 }\n\
             print(f(), log.join())"
        ),
        "7 a\n"
    );
    // So does a `break` out of a loop inside the block.
    assert_eq!(
        eval(
            "var log = [];\n\
             function f() {\n\
                 using a = { [Symbol.dispose]() { log.push('a') } };\n\
                 for (;;) { log.push('loop'); break }\n\
                 log.push('after');\n\
             }\n\
             f(); print(log.join())"
        ),
        "loop,after,a\n"
    );
    // `null` and `undefined` are legal and dispose to nothing.
    assert_eq!(
        eval(
            "function f() { using a = null; using b = undefined; return 1 }\n\
             print(f())"
        ),
        "1\n"
    );
}

#[test]
fn using_validates_at_the_declaration() {
    // A value that is not an object, or has no `Symbol.dispose`, fails before the body runs.
    assert_eq!(
        eval(
            "var ran = false;\n\
             try { (function () { using x = {}; ran = true })() } catch (e) {}\n\
             print(ran)"
        ),
        "false\n"
    );
    assert_eq!(
        eval(
            "var name;\n\
             try { (function () { using x = 42 })() } catch (e) { name = e.constructor.name }\n\
             print(name)"
        ),
        "TypeError\n"
    );
    // A non-callable disposer is a `TypeError` too.
    assert_eq!(
        throws("(function () { using x = { [Symbol.dispose]: 1 } })()"),
        // The position is the `.` of `Symbol.dispose`, not the declaration: the reference
        // records a source position for a member access and for nothing else in this
        // body, so the `using_dispose` epilogue — which records none of its own — inherits
        // the last one written.
        "TypeError: dispose method is not a function\n    \
         at <anonymous> (<input>:1:35)\n    at <eval> (<input>:1:52)"
    );
    // The method is snapshotted once, at the declaration: replacing it afterwards does not
    // change what runs.
    assert_eq!(
        eval(
            "var reads = 0, disposed = 0, target = {};\n\
             Object.defineProperty(target, Symbol.dispose, {\n\
                 get() { reads++; return function () { disposed++ } }\n\
             });\n\
             (function () { using x = target })();\n\
             print(reads, disposed)"
        ),
        "1 1\n"
    );
}

#[test]
fn failed_disposals_chain_into_suppressed_errors() {
    // Each failure is wrapped around the one before it, newest outermost:
    // LIFO disposes c, then b, then a, so `a` ends up on the outside.
    assert_eq!(
        eval(
            "var caught;\n\
             try {\n\
                 (function () {\n\
                     using a = { [Symbol.dispose]() { throw new Error('a') } };\n\
                     using b = { [Symbol.dispose]() { throw new Error('b') } };\n\
                     using c = { [Symbol.dispose]() { throw new Error('c') } };\n\
                 })();\n\
             } catch (e) { caught = e }\n\
             print(caught instanceof SuppressedError, caught.error.message,\n\
                   caught.suppressed.error.message,\n\
                   caught.suppressed.suppressed.message)"
        ),
        "true a b c\n"
    );
    // A body that throws still disposes, and the disposal failure wins over the body's.
    assert_eq!(
        eval(
            "var caught;\n\
             try {\n\
                 (function () {\n\
                     using a = { [Symbol.dispose]() { throw new Error('dispose') } };\n\
                     throw new Error('body');\n\
                 })();\n\
             } catch (e) { caught = e }\n\
             print(caught instanceof SuppressedError, caught.error.message,\n\
                   caught.suppressed.message)"
        ),
        "true dispose body\n"
    );
    // Rewriting `SuppressedError.prototype.constructor` must not hijack the engine's own
    // wrapping: the aggregate is built from the prototype, not by calling the constructor.
    assert_eq!(
        eval(
            "var saved = SuppressedError.prototype.constructor, hijacked = false;\n\
             SuppressedError.prototype.constructor = function () { hijacked = true };\n\
             try {\n\
                 (function () {\n\
                     using a = { [Symbol.dispose]() { throw new Error('a') } };\n\
                     using b = { [Symbol.dispose]() { throw new Error('b') } };\n\
                 })();\n\
             } catch (e) {}\n\
             SuppressedError.prototype.constructor = saved;\n\
             print(hijacked)"
        ),
        "false\n"
    );
}

#[test]
fn for_of_using_disposes_each_iteration() {
    // The element is validated per iteration, so a bad one fails on its own turn.
    assert_eq!(
        eval(
            "var iters = 0, name;\n\
             try {\n\
                 (function () {\n\
                     for (using x of [{ [Symbol.dispose]() {} }, 42]) { iters++ }\n\
                 })();\n\
             } catch (e) { name = e.constructor.name }\n\
             print(iters, name)"
        ),
        "1 TypeError\n"
    );
    // …and a good run disposes after each iteration body, not at the end of the loop.
    assert_eq!(
        eval(
            "var log = [];\n\
             (function () {\n\
                 for (using x of [\n\
                     { tag: 'a', [Symbol.dispose]() { log.push(this.tag) } },\n\
                     { tag: 'b', [Symbol.dispose]() { log.push(this.tag) } },\n\
                 ]) { log.push('iter') }\n\
             })();\n\
             print(log.join())"
        ),
        "iter,a,iter,b\n"
    );
}

#[test]
fn disposable_stack_moves_through_the_intrinsic_prototype() {
    assert_eq!(
        eval(
            "var saved = DisposableStack, disposed = 0;\n\
             var ds = new saved();\n\
             ds.use({ [Symbol.dispose]() { disposed++ } });\n\
             DisposableStack = class Other {};\n\
             var moved = ds.move();\n\
             var same = Object.getPrototypeOf(moved) === saved.prototype;\n\
             moved.dispose();\n\
             DisposableStack = saved;\n\
             print(same, disposed, moved.disposed)"
        ),
        "true 1 true\n"
    );
    // `defer` takes a plain callback, `adopt` gives a resource a disposer.
    assert_eq!(
        eval(
            "var log = [];\n\
             var stack = new DisposableStack();\n\
             stack.defer(function () { log.push('deferred') });\n\
             stack.adopt({ n: 3 }, function (value) { log.push('adopted' + value.n) });\n\
             stack.dispose();\n\
             print(log.join())"
        ),
        "adopted3,deferred\n"
    );
    // A stack can itself be a `using` resource.
    assert_eq!(
        eval(
            "var log = [];\n\
             (function () {\n\
                 using stack = new DisposableStack();\n\
                 stack.use({ [Symbol.dispose]() { log.push('inner') } });\n\
                 log.push('body');\n\
             })();\n\
             print(log.join())"
        ),
        "body,inner\n"
    );
}

#[test]
fn boxed_primitives_report_their_own_tag() {
    // `Object(sym)` is a real wrapper: `valueOf` hands the symbol back and the object tags
    // as a Symbol rather than an Object.
    assert_eq!(
        eval(
            "var s = Symbol('aaa'); var b = Object(s);\n\
              print(b.valueOf() === s, b.toString(), typeof b, Object.prototype.toString.call(b))"
        ),
        "true Symbol(aaa) object [object Symbol]\n"
    );
    assert_eq!(
        eval(
            "print(Object.prototype.toString.call('x'),\n\
                   Object.prototype.toString.call(1),\n\
                   Object.prototype.toString.call(true),\n\
                   Object.prototype.toString.call({}))"
        ),
        "[object String] [object Number] [object Boolean] [object Object]\n"
    );
}

#[test]
fn generator_resumes_after_calling_a_function() {
    // A generator body that calls an ordinary function must survive the call: the callee's
    // `return` ends *its* frame, not the generator's. Getting this wrong is silent — the
    // generator reports the callee's value as its own result and marks itself done.
    assert_eq!(
        eval(
            "function *f() { var r = yield 1; return 3 }\n\
             function *g() { var r = yield 1; (function () {}()); return 3 }\n\
             function *h() { var r = yield 1; return r }\n\
             var a = f(); a.next(); var ra = a.next(9);\n\
             var b = g(); b.next(); var rb = b.next(9);\n\
             var c = h(); c.next(); var rc = c.next(9);\n\
             print(ra.value, ra.done, rb.value, rb.done, rc.value, rc.done)"
        ),
        "3 true 3 true 9 true\n"
    );
    // A throw from a called function still reaches the generator's own `catch`.
    assert_eq!(
        eval(
            "function boom() { throw new Error('boom') }\n\
             function *a() { try { yield 1; boom() } catch (e) { yield 'caught:' + e.message } }\n\
             var g = a(); g.next(); var v = g.next();\n\
             print(v.value, v.done)"
        ),
        "caught:boom false\n"
    );
}

#[test]
fn regexp_unicode_mode_and_case_folding() {
    // `u` tightens the grammar: `{`, `}` and `]` must be escaped, unlike Annex B, where
    // they are ordinary literals.
    for pattern in ["aaa]", "a}", "a{"] {
        assert!(
            throws(&format!("new RegExp({pattern:?}, 'u')")).starts_with("SyntaxError"),
            "{pattern} should be a SyntaxError under u"
        );
        assert_eq!(
            eval(&format!(
                "try {{ new RegExp({pattern:?}); print('ok') }} catch (e) {{ print(e.name) }}"
            )),
            "ok
",
            "{pattern} is a literal without u"
        );
    }
    // `\b` is backspace inside a class and a word boundary outside it.
    assert_eq!(
        eval("print(/[\\b]/.test('\\b'), /\\b/.test('a'))"),
        "true true\n"
    );
    // Property escapes, and the case folding that applies to them.
    assert_eq!(
        eval("print('aAbBcC#4'.replace(/\\p{Lower}/gu, 'X'))"),
        "XAXBXC#4\n"
    );
    assert_eq!(
        eval("print('aAbBcC#4'.replace(/\\p{Upper}/gui, 'X'))"),
        "XXXXXX#4\n"
    );
    // Negation applies to the *set*, then the character is canonicalised — so `\P{Lower}`
    // matches `a` under `i`, because `a` canonicalises to the `A` that is in the complement.
    assert_eq!(
        eval("print('aAbBcC#4'.replace(/\\P{Lower}/gui, 'X'))"),
        "XXXXXXXX\n"
    );
    // A case-insensitive range has to fold both sides, not only the input.
    assert_eq!(eval("print(/[A-Z]/i.test('a'))"), "true\n");
    // …without breaking a range whose bounds do not survive folding.
    assert_eq!(
        eval("print(/[A-_]/.test('a'), /[A-_]/.test('^'))"),
        "false true\n"
    );
}

#[test]
fn typed_arrays_are_views_onto_a_buffer() {
    // The whole point of the type: two views of one buffer see each other's writes.
    assert_eq!(
        eval(
            "var b = new ArrayBuffer(8); var u = new Uint8Array(b); var i = new Int32Array(b);\n\
              i[0] = -1; print(u.join(','))"
        ),
        "255,255,255,255,0,0,0,0\n"
    );
    // `subarray` shares storage; `slice` copies.
    assert_eq!(
        eval(
            "var a = new Uint8Array([1, 2, 3, 4]);\n\
              var s = a.subarray(1, 3); s[0] = 9;\n\
              var c = a.slice(1, 3); c[0] = 7;\n\
              print(a.join(','), s.join(','), c.join(','))"
        ),
        "1,9,3,4 9,3 7,3\n"
    );
    // `.set` reads its source before writing, so `a.set(a)` is a no-op rather than a smear.
    assert_eq!(
        eval(
            "var a = new Uint8Array([1, 2, 3, 4]); a.set([10, 11], 2); a.set(a.subarray(0, 2), 2);\n\
              print(a.join(','))"
        ),
        "1,2,1,2\n"
    );
}

#[test]
fn typed_array_stores_wrap_and_clamp() {
    // An integer element type wraps at its own width; `Int8Array` of `255` is `-1`, and
    // `Int32Array` of `2^32 - 1` is `-1` as well.
    assert_eq!(
        eval(
            "var a = new Int8Array(1); a[0] = 255; var b = new Int32Array(1);\n\
              b[0] = Math.pow(2, 32) - 1; print(a[0], b[0])"
        ),
        "-1 -1\n"
    );
    // `Uint8ClampedArray` clamps instead, and rounds half to *even*: `0.5` is `0`, `2.5` is
    // `2`, `1.5` is `2`.
    assert_eq!(
        eval(
            "var a = new Uint8ClampedArray(5);\n\
              a[0] = -100; a[1] = 1.5; a[2] = 0.5; a[3] = 1233.5; a[4] = NaN;\n\
              print(a.join(','))"
        ),
        "0,2,0,255,0\n"
    );
    // …and a float view round-trips through half precision.
    assert_eq!(
        eval("print(new Float16Array([1, 0.5, -2]).join(','))"),
        "1,0.5,-2\n"
    );
}

#[test]
fn typed_array_writes_convert_their_value_before_storing() {
    // The value conversion is `ToNumber`/`ToBigInt`, both of which are observable script.
    // Storing the raw `Value` made every object land as `NaN`, so a `valueOf` that returned
    // a number was silently ignored: `new Uint8Array([{valueOf(){return 5}}])` was `0`.
    assert_eq!(
        eval(
            "var a = new Uint8Array([{valueOf: function () { return 5; }}, '7', true]);\n\
              print(a.join(','))"
        ),
        "5,7,1\n"
    );
    // `a[i] = obj` takes the same path, so it has to convert too.
    assert_eq!(
        eval(
            "var b = new Float64Array(1); b[0] = {valueOf: function () { return 0.5; }};\n\
              print(b[0])"
        ),
        "0.5\n"
    );
    // A BigInt element type runs `ToBigInt` on each value, so a BigInt-returning `valueOf`
    // works and a String parses — but a Number is refused, and the two failures are
    // *different kinds*: `TypeError` for the Number, `SyntaxError` for a bad literal.
    assert_eq!(
        eval(
            "var c = new BigInt64Array([{valueOf: function () { return 3n; }}, '4', true]);\n\
              print(c.join(','))"
        ),
        "3,4,1\n"
    );
    assert!(throws("new BigInt64Array([1])").starts_with("TypeError"));
    assert_eq!(
        throws("new BigInt64Array(['nope'])"),
        "SyntaxError: invalid bigint literal\n    at BigInt64Array (native)\n    \
         at <eval> (<input>:1:18)"
    );
    // A Symbol has no number form at all, so both element families refuse it rather than
    // storing `NaN` or `0n`.
    assert!(throws("new Uint8Array([Symbol()])").starts_with("TypeError"));
    assert!(throws("new BigInt64Array([Symbol()])").starts_with("TypeError"));
}

#[test]
fn to_bigint_differs_from_the_bigint_constructor_on_a_number() {
    // §7.1.14 versus §21.2.1: `BigInt(1)` is `1n` but `ToBigInt(1)` is a `TypeError`.
    // Routing one through the other made `BigInt.asIntN(8, 1)` answer `1n` where the
    // reference throws — and it is the same substitution that made `new BigInt64Array([1])`
    // look legitimate.
    assert!(throws("BigInt.asIntN(8, 1)").starts_with("TypeError"));
    assert!(throws("BigInt.asUintN(8, 1)").starts_with("TypeError"));
    // A String parses, with the radix forms and none of the sign rules of a Number.
    assert_eq!(
        eval(
            "print(BigInt.asIntN(16, '255'), BigInt.asIntN(16, '0xff'),\n\
              BigInt.asIntN(16, true), BigInt.asIntN(16, ''))"
        ),
        "255n 255n 1n 0n\n"
    );
    // `StrNonDecimalIntegerLiteral` carries no sign, so these are `SyntaxError`s.
    for source in [
        "BigInt('-0x10')",
        "BigInt('+0x10')",
        "BigInt('- 1')",
        "BigInt(' +0x10 ')",
    ] {
        assert!(
            throws(source).starts_with("SyntaxError"),
            "{source} should be a SyntaxError"
        );
    }
    // An object is `ToPrimitive`d first, and `Symbol()` is not convertible at all. That
    // last one used to recurse forever: `to_primitive` hands a symbol straight back, so the
    // conversion re-entered itself on the same value until the process aborted.
    assert_eq!(
        eval("print(BigInt({valueOf: function () { return 12n; }}), BigInt(Object(5n)))"),
        "12n 5n\n"
    );
    assert!(throws("BigInt(Symbol())").starts_with("TypeError"));
    assert!(throws("BigInt.asIntN(8, Symbol())").starts_with("TypeError"));
}

#[test]
fn weak_collections_do_not_keep_their_keys_alive() {
    // The whole point of `WeakMap`: an entry keyed by an otherwise-unreachable object is
    // reclaimed with that object. Here that happens the instant the last strong handle goes,
    // because the engine frees on release rather than waiting for a collector.
    assert_eq!(
        eval(
            "var wm = new WeakMap();\n\
             var k = {};\n\
             wm.set(k, 'v');\n\
             print(wm.get(k), wm.has(k));\n\
             k = null;\n\
             print(wm.has({}), wm.get({}))"
        ),
        "v true\nfalse undefined\n"
    );
    // A `WeakSet` is the same machinery without a value slot.
    assert_eq!(
        eval(
            "var ws = new WeakSet(); var o = {};\n\
             ws.add(o); print(ws.has(o)); o = null; print(ws.has({}))"
        ),
        "true\nfalse\n"
    );
    // A key has to be an object or a symbol; a primitive is a `TypeError` from `set`/`add`
    // but merely `undefined`/`false` from the readers.
    assert!(throws("new WeakMap().set(1, 2)").starts_with("TypeError"));
    assert!(throws("new WeakSet().add('s')").starts_with("TypeError"));
    assert_eq!(
        eval("print(new WeakMap().get(1), new WeakMap().has(1), new WeakSet().delete(1))"),
        "undefined false false\n"
    );
    // A *registered* symbol cannot be held weakly (it never dies), but a plain one and a
    // well-known one can — the `symbols-as-weakmap-keys` rule.
    assert!(throws("new WeakMap().set(Symbol.for('k'), 1)").starts_with("TypeError"));
    assert_eq!(
        eval(
            "var wm2 = new WeakMap(); var sym = Symbol('a');\n\
             wm2.set(sym, 7); wm2.set(Symbol.hasInstance, 8);\n\
             print(wm2.get(sym), wm2.get(Symbol.hasInstance))"
        ),
        "7 8\n"
    );
}

#[test]
fn weak_ref_derefs_until_the_target_dies() {
    assert_eq!(
        eval(
            "var o = {}; var r = new WeakRef(o);\n\
             print(r.deref() === o);\n\
             o = null;\n\
             print(r.deref() === undefined)"
        ),
        "true\ntrue\n"
    );
    // A symbol is a valid target too; a primitive is not.
    assert_eq!(
        eval("var s = Symbol('t'); print(new WeakRef(s).deref() === s)"),
        "true\n"
    );
    assert!(throws("new WeakRef(1)").starts_with("TypeError"));
    assert!(throws("new WeakRef()").starts_with("TypeError"));
    // `WeakRef` is a constructor only: calling it without `new` is refused.
    assert!(throws("WeakRef({})").starts_with("TypeError"));
}

#[test]
fn finalization_registry_runs_its_callback_at_a_safe_point() {
    // The callback runs at a job boundary, not from inside a drop: the engine never runs
    // script while it is holding an internal borrow. A host can force the point with the
    // collector hook.
    assert_eq!(
        eval(
            "var seen = [];\n\
             var fr = new FinalizationRegistry(function (held) { seen.push(held); });\n\
             (function () { var target = {}; fr.register(target, 'held'); })();\n\
             print(seen.length);\n\
             __gc();\n\
             print(seen.length, seen[0])"
        ),
        "0\n1 held\n"
    );
    // `unregister` cancels by `SameValue` token, and the held value must not be the target
    // (it would be kept alive by the registry forever).
    assert_eq!(
        eval(
            "var fired = 0;\n\
             var fr2 = new FinalizationRegistry(function () { fired++; });\n\
             var token = {};\n\
             (function () { var t = {}; fr2.register(t, 1, token); })();\n\
             print(fr2.unregister(token));\n\
             __gc();\n\
             print(fired)"
        ),
        "true\n0\n"
    );
    assert!(throws("new FinalizationRegistry(1)").starts_with("TypeError"));
    assert_eq!(
        eval(
            "var t = {};\n\
             try { new FinalizationRegistry(function(){}).register(t, t) }\n\
             catch (e) { print(e.name) }"
        ),
        "TypeError\n"
    );
}

#[test]
fn typed_array_callbacks_receive_their_this_arg() {
    // The same root cause as the Array methods two rounds earlier: `call_typed` passed
    // `undefined` to `[[Call]]`, so `typedArray.map(f, thisArg)` dropped it. test262's
    // `map`/`filter`/`forEach`/`some`/`every`/`find`/`findIndex` callbackfn-this cases are
    // nothing but `assert(this === thisArg)`.
    //
    // Each method is checked on its own rather than through a shared counter: the
    // short-circuiting ones (`some`/`every`/`find`/`findIndex`) stop early by design, so a
    // single counter would measure the short-circuit as much as the `this` binding.
    assert_eq!(
        eval(
            "var t = { tag: 1 };\n\
             var a = new Uint8Array([1, 2, 3]);\n\
             function bound(f) { var ok = true; f(ok); return ok; }\n\
             var results = [\n\
               a.map(function (v) { return this === t ? v : -1; }, t).join(),\n\
               a.filter(function () { return this === t; }, t).length,\n\
               a.some(function () { return this === t; }, t),\n\
               a.every(function () { return this === t; }, t),\n\
               a.find(function () { return this === t; }, t),\n\
               a.findIndex(function () { return this === t; }, t)\n\
             ];\n\
             var seen = [];\n\
             a.forEach(function () { seen.push(this === t); }, t);\n\
             print(results.join('/'), seen.length, seen.every(Boolean))"
        ),
        "1,2,3/3/true/true/1/0 3 true\n"
    );
    // `reduce`/`reduceRight` are the exception and must stay one: their second argument is
    // the initial accumulator, so no `thisArg` is read — and in sloppy mode the callback's
    // `this` is therefore the global object, not `undefined`.
    assert_eq!(
        eval(
            "var a = new Uint8Array([1, 2]);\n\
             print(a.reduce(function (x, y) { return x + y; }, 10),\n\
                   a.reduceRight(function (x, y) { return x + y; }, 10),\n\
                   a.reduce(function (x, y) { return this === globalThis ? x + y : -1; }, 10))"
        ),
        "13 13 13\n"
    );
}

#[test]
fn set_methods_take_a_set_like_record_not_just_a_set() {
    // §24.2.3.13–.19 all take a `SetRecord`: any object with a numeric `size`, a `has`
    // method and a `keys` method. That is why they cannot be layered on
    // `Set.prototype.has` — the argument need not be a `Set` at all.
    assert_eq!(
        eval(
            "var a = new Set([1, 2, 3]);\n\
             var b = new Set([2, 3, 4]);\n\
             function sorted(set) { return set instanceof Set ? [...set].sort().join() : set; }\n\
             print(sorted(a.union(b)), sorted(a.intersection(b)),\n\
                   sorted(a.difference(b)), sorted(a.symmetricDifference(b)))"
        ),
        "1,2,3,4 2,3 1 1,4\n"
    );
    assert_eq!(
        eval(
            "var a = new Set([1, 2]);\n\
             var like = { size: 1, has: function (k) { return k === 9; },\n\
                          keys: function () { return [9][Symbol.iterator](); } };\n\
             print(a.isSubsetOf(new Set([1, 2, 3])), a.isSubsetOf(new Set([1])));\n\
             print(a.isSupersetOf(new Set([1])), a.isSupersetOf(new Set([1, 9])));\n\
             print(a.isDisjointFrom(new Set([9])), a.isDisjointFrom(new Set([1])));\n\
             print([...a.union(like)].sort().join())"
        ),
        "true false\ntrue false\ntrue false\n1,2,9\n"
    );
    // `GetSetRecord` validates all three members, and `size` has to be a number — even
    // for the methods that never call `keys`.
    assert!(throws("new Set().union({ has: function () {} })").starts_with("TypeError"));
    assert!(
        throws("new Set().union({ size: 'x', has: function () {}, keys: function () {} })")
            .starts_with("TypeError")
    );
    assert!(
        throws("new Set().difference({ size: 1, has: function () {}, keys: {} })")
            .starts_with("TypeError")
    );
    assert!(
        throws("new Set().isSubsetOf({ size: 1, has: function () {}, keys: undefined })")
            .starts_with("TypeError")
    );
}

#[test]
fn uri_and_escape_globals_follow_their_annex_b_rules() {
    // `encodeURI` keeps the URI's own delimiters; `encodeURIComponent` does not. This pair
    // is the whole difference between the two, and it was missing entirely.
    assert_eq!(
        eval("print(encodeURI('a b/c?d=e&f#g'), encodeURIComponent('a b/c?d=e&f#g'))"),
        "a%20b/c?d=e&f#g a%20b%2Fc%3Fd%3De%26f%23g\n"
    );
    // `decodeURI` puts a decoded reserved character back in its `%XX` form.
    assert_eq!(
        eval("print(decodeURI('%2F%20'), decodeURIComponent('%2F%20'))"),
        "%2F  / \n"
    );
    // `escape` works on *code units*, so `\u00FF` is one byte (`%FF`) while
    // `encodeURIComponent` would produce the UTF-8 pair. Anything wider is `%uXXXX`.
    assert_eq!(
        eval("print(escape('a b'), escape('\\u00ff'), escape('\\u4e2d'), escape('@*_+-./'))"),
        "a%20b %FF %u4E2D @*_+-./\n"
    );
    // `unescape` is the inverse and leaves a stray `%` alone rather than throwing.
    assert_eq!(
        eval(
            "print(unescape('a%20b'), unescape('%FF') === '\\u00ff',\n\
                   unescape('%u4E2D'), unescape('100%'))"
        ),
        "a b true 中 100%\n"
    );
    // A malformed escape is a `URIError` from the URI functions, but not from `unescape`.
    assert!(throws("decodeURIComponent('%')").starts_with("URIError"));
    assert!(throws("decodeURI('%zz')").starts_with("URIError"));
}

#[test]
fn aggregate_error_takes_an_iterable_and_a_cause() {
    assert_eq!(
        eval(
            "var e = new AggregateError([1, 2], 'msg');\n\
             print(e.name, e.message, e.errors.join(), e instanceof Error,\n\
                   e instanceof AggregateError, e.toString())"
        ),
        "AggregateError msg 1,2 true true AggregateError: msg\n"
    );
    // `errors` is an own, non-enumerable data property; `length` is 2 because the
    // constructor takes `(errors, message, options)`.
    assert_eq!(
        eval(
            "var e = new AggregateError([1]);\n\
             print(Object.getOwnPropertyDescriptor(e, 'errors').enumerable,\n\
                   AggregateError.length, AggregateError.name)"
        ),
        "false 2 AggregateError\n"
    );
    // `InstallErrorCause` tests `in`, so `{cause: undefined}` installs the property.
    assert_eq!(
        eval(
            "print(new AggregateError([], 'm', { cause: 7 }).cause,\n\
                   'cause' in new AggregateError([], 'm'),\n\
                   'cause' in new AggregateError([], 'm', { cause: undefined }))"
        ),
        "7 false true\n"
    );
    // A missing `errors` is a `TypeError` from `IteratorToList`, called without `new` too.
    assert!(throws("new AggregateError()").starts_with("TypeError"));
    assert_eq!(eval("print(AggregateError([1], 'm').message)"), "m\n");
}

#[test]
fn string_methods_coerce_their_receiver_but_to_string_does_not() {
    // §22.1: the methods run `RequireObjectCoercible` then `ToString`, so a non-string
    // receiver is converted. Only `toString`/`valueOf` run `thisStringValue`, a brand
    // check. Treating them all as brand checks made 116 test262 cases fail.
    assert_eq!(
        eval(
            "print(String.prototype.trim.call(123),\n\
                   String.prototype.toUpperCase.call(true),\n\
                   String.prototype.slice.call(123, 1),\n\
                   String.prototype.includes.call({ toString: function () { return 'ab'; } }, 'b'))"
        ),
        "123 TRUE 23 true\n"
    );
    // `null` and `undefined` are the one refusal: `RequireObjectCoercible` comes first.
    assert!(throws("String.prototype.trim.call(null)").starts_with("TypeError"));
    assert!(throws("String.prototype.trim.call(undefined)").starts_with("TypeError"));
    // A Symbol has no string form at all, so `ToString` refuses it too.
    assert!(throws("String.prototype.trim.call(Symbol())").starts_with("TypeError"));
    // …but the two brand-checking methods refuse everything that is not a string.
    assert!(throws("String.prototype.toString.call(123)").starts_with("TypeError"));
    assert!(throws("String.prototype.valueOf.call(123)").starts_with("TypeError"));
    assert!(throws("String.prototype.toString.call({})").starts_with("TypeError"));
    assert_eq!(
        eval("print(String.prototype.toString.call(new String('x')))"),
        "x\n"
    );
}

#[test]
fn string_split_converts_its_separator() {
    // `ToString(separator)`, so an object separator is observable — and a `toString` that
    // answers another object is a `TypeError` out of `ToPrimitive`. Leaving a non-string
    // separator alone made this "pass" for the wrong reason: the receiver refused first.
    assert_eq!(
        eval("print('a-b'.split({ toString: function () { return '-'; } }).join('|'))"),
        "a|b\n"
    );
    assert!(
        throws("'1'.split({ toString: function () { return /x/; } })").starts_with("TypeError")
    );
    // `"".split()` is `[""]`, not `[]`: §22.1.3.23 step 7 wraps the receiver whatever it
    // is. An empty *separator* still splits into code points.
    assert_eq!(
        eval("print('abc'.split().length, ''.split().length, 'abc'.split('').join('|'))"),
        "1 1 a|b|c\n"
    );
}

#[test]
fn typed_array_reads_and_detachment() {
    // Out-of-range reads and writes are silently `undefined`/ignored, not errors.
    assert_eq!(
        eval("var a = new Uint8Array(2); a[5] = 1; print(String(a[5]), a.length)"),
        "undefined 2\n"
    );
    // `transfer()` detaches: the byte count drops to 0 and every index reads `undefined`,
    // which all the views of that buffer see at once.
    assert_eq!(
        eval(
            "var b = new ArrayBuffer(16); var a = new Uint8Array(b); a.fill(42);\n\
              var before = a[0]; b.transfer();\n\
              print(before, String(a[0]), a.length, b.byteLength)"
        ),
        "42 undefined 0 0\n"
    );
    // A misaligned or oversized window is a `RangeError`.
    assert_eq!(
        throws("new Uint32Array(new ArrayBuffer(16), 2, 1)"),
        "RangeError: invalid offset\n    at Uint32Array (native)\n    \
         at <eval> (<input>:1:16)"
    );
    assert_eq!(
        throws("new Uint32Array(new ArrayBuffer(4), 0, 2)"),
        "RangeError: invalid length\n    at Uint32Array (native)\n    \
         at <eval> (<input>:1:16)"
    );
    // One argument means "the rest of the buffer", so a missing length is not a `NaN` error.
    assert_eq!(
        eval("var b = new ArrayBuffer(16); print(new Uint8Array(b).length)"),
        "16\n"
    );
}

#[test]
fn strings_hold_unpaired_surrogates() {
    // The whole reason for the WTF-8 representation: `String.fromCharCode` takes a code
    // unit, and a unit with no partner is a legal string.
    assert_eq!(
        eval(
            "var s = String.fromCharCode(0xD800);\n\
              print(s.length, s.charCodeAt(0))"
        ),
        "1 55296\n"
    );
    // Building a run of units, which is what a script does when it assembles a string.
    assert_eq!(
        eval(
            "var s = ''; for (var i = 0; i < 5; i++) s += String.fromCharCode(0xD800 + i);\n\
              print(s.length, s.charCodeAt(0), s.charCodeAt(4), String(s.charCodeAt(9)))"
        ),
        "5 55296 55300 NaN\n"
    );
    // `length` and indexing count code *units*, so an astral character is two of them.
    assert_eq!(
        eval("print('\\u{1F600}'.length, String.fromCharCode(0xD800, 0xDC00).length)"),
        "2 2\n"
    );
    // `codePointAt` recombines a pair; `charCodeAt` does not.
    assert_eq!(
        eval(
            "var s = String.fromCharCode(0xD800, 0xDC00);\n\
              print(s.codePointAt(0), s.charCodeAt(0), s.charCodeAt(1))"
        ),
        "65536 55296 56320\n"
    );
}

#[test]
fn concatenation_keeps_the_encoding_canonical() {
    // A surrogate pair split across a `+` must produce the *same* string as the astral
    // character, or equality and property keys would disagree with the language.
    assert_eq!(
        eval("print(String.fromCharCode(0xD800) + String.fromCharCode(0xDC00) === '\\u{10000}')"),
        "true\n"
    );
    assert_eq!(
        eval("print((String.fromCharCode(0xD800) + String.fromCharCode(0xDC00)).length)"),
        "2\n"
    );
    // …and the same through `+=`, which is how a script usually builds one.
    assert_eq!(
        eval(
            "var s = ''; s += String.fromCharCode(0xD83D); s += String.fromCharCode(0xDE00);\n\
              print(s.length, s === '\\u{1F600}')"
        ),
        "2 true\n"
    );
    // Two unpaired surrogates that are *not* a pair stay two separate units.
    assert_eq!(
        eval("print((String.fromCharCode(0xD800) + String.fromCharCode(0xD800)).length)"),
        "2\n"
    );
}

#[test]
fn a_lone_surrogate_key_is_its_own_property() {
    // A key with an unpaired surrogate must not collide with the replacement character,
    // which is what a lossy conversion would do.
    assert_eq!(
        eval(
            "var o = {};\n\
              o[String.fromCharCode(0xD800)] = 1;\n\
              o[String.fromCharCode(0xFFFD)] = 2;\n\
              print(o[String.fromCharCode(0xD800)], o[String.fromCharCode(0xFFFD)],\n\
                    Object.keys(o).length)"
        ),
        "1 2 2\n"
    );
}

#[test]
fn indexing_a_long_string_stays_linear() {
    // `charCodeAt` in a loop must not re-decode from the start each time: it is the one
    // shape a script uses to walk a whole string, so the code units are cached on first
    // use. 60k units is enough that a quadratic implementation would take minutes.
    assert_eq!(
        eval(
            "var s = ''; for (var i = 0; i < 60000; i++) s += String.fromCharCode(i & 0xffff);\n\
              var bad = 0;\n\
              for (var i = 0; i < 60000; i++) if (s.charCodeAt(i) !== (i & 0xffff)) bad++;\n\
              print(s.length, bad)"
        ),
        "60000 0\n"
    );
}

#[test]
fn bigint_is_exact_at_any_width() {
    // The canonical representation is what makes a computed value equal to itself.
    assert_eq!(
        eval("print(2n ** 1000n === 2n ** 1000n, 2n ** 1000n - (2n ** 1000n - 1n))"),
        "true 1n\n"
    );
    assert_eq!(
        eval("print(1n + 2n, 10n - 3n, 6n * 7n, 7n / 2n, 7n % 2n, 1n << 128n)"),
        "3n 7n 42n 3n 1n 340282366920938463463374607431768211456n\n"
    );
    assert_eq!(eval("print(typeof 1n, -5n, ~0n)"), "bigint -5n -1n\n");
    // `>>` is arithmetic: `-1n >> 1n` is `-1n`, not `0n`.
    assert_eq!(
        eval("print(-1n >> 1n, -3n >> 1n, -1n & 3n, -1n | 3n)"),
        "-1n -2n 3n -1n\n"
    );
}

#[test]
fn bigint_and_number_never_mix_in_arithmetic() {
    // The trace is part of the expectation: `qjs` reports a pending exception with
    // `JS_PrintValue`, which for an error prints its stack.
    for (expression, column) in [("1n + 1", 4), ("1n * 2", 4), ("1 - 1n", 3)] {
        assert_eq!(
            throws(expression),
            format!(
                "TypeError: cannot convert bigint to number\n    at <eval> (<input>:1:{column})"
            ),
            "{expression}"
        );
    }
    // Relation is the exception: it compares the mathematical values, not rounded ones.
    assert_eq!(
        eval("print(-1n < 1n, 2n < 2.5, 3n > 2.5)"),
        "true true true\n"
    );
    // …and loose equality crosses the types while strict does not.
    assert_eq!(
        eval("print(1n == 1, 1n === 1, 1n == '1')"),
        "true false true\n"
    );
}

#[test]
fn bigint_conversion_is_exact_or_refuses() {
    assert_eq!(
        eval("print(BigInt(5), BigInt('123'), BigInt(true), BigInt('0x1f'))"),
        "5n 123n 1n 31n\n"
    );
    // `StringToBigInt` reads an empty literal as zero, while a lone sign stays a
    // `SyntaxError` — that pair is why the empty case cannot simply be "no digits".
    assert_eq!(
        eval("print(BigInt(''), BigInt('   '), BigInt('  123  '))"),
        "0n 0n 123n\n"
    );
    for source in ["BigInt('+')", "BigInt('-')", "BigInt('\\x00a')"] {
        assert!(
            throws(source).starts_with("SyntaxError"),
            "{source} should be a SyntaxError"
        );
    }
    // A fraction has no exact bigint form, so it is a `RangeError` rather than a truncation.
    assert!(throws("BigInt(1.5)").starts_with("RangeError"));
    // A bigint is a primitive, so there is no wrapper to construct — but `BigInt` *is*
    // constructible as far as `[[Construct]]` is concerned (the reference registers it with
    // `JS_CFUNC_constructor_or_func`), and the refusal happens inside the native function.
    // That is why the trace has an `at BigInt (native)` frame above the caller.
    assert_eq!(
        throws("new BigInt(1)"),
        "TypeError: BigInt is not a constructor\n    at BigInt (native)\n    \
         at <eval> (<input>:1:11)"
    );
    // The message names `new.target`, not the callee: a subclass constructed through
    // `super()` reports its own name. Its frame sits at the class body's closing `}`
    // because a class that writes no constructor still gets one, created at that token.
    assert_eq!(
        throws("class B extends BigInt {}; new B(1)"),
        "TypeError: B is not a constructor\n    at BigInt (native)\n    \
         at B (<input>:1:25)\n    at <eval> (<input>:1:33)"
    );
    assert_eq!(
        eval("print((255n).toString(16), BigInt.asIntN(8, 128n))"),
        "ff -128n\n"
    );
    // `Number()` of a bigint rounds to the nearest double, losing width past 53 bits.
    assert_eq!(
        eval("print(Number(1n), Number(0xffffffffffffffffn))"),
        "1 18446744073709552000\n"
    );
}

#[test]
fn bigint_obeys_the_number_rules_for_truth_and_equality() {
    // `0n` is falsy. Treating every bigint as truthy made `if (b & 1n)` branch
    // unconditionally, which silently corrupted bigint algorithms that test a bit —
    // `compute_pi` drifted from the 29th digit onwards.
    assert_eq!(
        eval("print(0n ? 'T' : 'F', 1n ? 'T' : 'F', !0n, Boolean(-1n))"),
        "F T true true\n"
    );
    // `++`/`--` keep a bigint a bigint. Routing them through `ToNumber` produced `NaN`,
    // so `for (i = 0n; i < n; i++)` ran exactly once.
    assert_eq!(
        eval("var i = 0n; print(i++, i, ++i, typeof i); var j = 3n; print(j--, j)"),
        "0n 1n 2n bigint\n3n 2n\n"
    );
    // Unary `+` asks for a *number*, which a bigint cannot become, so it is a `TypeError`
    // rather than the `NaN` it used to be.
    assert!(throws("+1n").starts_with("TypeError"));
    // Loose equality compares the exact integers, not two rounded doubles:
    // `100000000000000000001n` and `1e20` round to the same double but are not equal.
    // A boolean is `ToNumber`ed first, so `true == 1n` holds.
    assert_eq!(
        eval(
            "print(2 == 3n, 2 == 2n, '' == 0n, 2.5 == 2n, true == 1n, false == 0n,\n\
             100000000000000000000n == 1e20, 100000000000000000001n == 1e20, null == 0n)"
        ),
        "false true true false true true true false false\n"
    );
    // `+` concatenates before it ever considers the numeric types.
    assert_eq!(eval("print('a' + 1n, 1n + 'b')"), "a1 1b\n");
    assert!(throws("1n + 1").starts_with("TypeError"));
}

#[test]
fn map_keys_use_same_value_zero() {
    // `NaN` equals itself as a key, which `===` does not give.
    assert_eq!(
        eval("var m = new Map(); m.set(NaN, 'nan'); print(m.get(NaN), m.size)"),
        "nan 1\n"
    );
    // Numbers, strings and bigints are three different keys even when they look alike.
    assert_eq!(
        eval(
            "var m = new Map(); m.set(1, 'n'); m.set('1', 's'); m.set(1n, 'b');\n\
              print(m.size, m.get(1), m.get('1'), m.get(1n))"
        ),
        "3 n s b\n"
    );
    // Objects key by identity, never structurally.
    assert_eq!(
        eval(
            "var m = new Map(); var a = {}, b = {}; m.set(a, 'a');\n\
              print(m.get(a), m.get(b))"
        ),
        "a undefined\n"
    );
    // Insertion order is iteration order, and a re-set key keeps its position.
    assert_eq!(
        eval(
            "var m = new Map(); m.set(1, 'a'); m.set(2, 'b'); m.set(1, 'c');\n\
              var log = []; m.forEach(function (v, k) { log.push(k + ':' + v) });\n\
              print(m.size, log.join(','))"
        ),
        "2 1:c,2:b\n"
    );
}

#[test]
fn map_and_set_surface() {
    assert_eq!(
        eval(
            "var m = new Map([[1, 'a'], [2, 'b']]);\n\
              print(m.size, m.has(1), m.delete(1), m.has(1), m.size)"
        ),
        "2 true true false 1\n"
    );
    // A `Set` deduplicates and its entries repeat the value.
    assert_eq!(
        eval(
            "var s = new Set([1, 2, 2, 3]);\n\
              print(s.size, [...s.entries()].map(e => e.join('=')).join(','))"
        ),
        "3 1=1,2=2,3=3\n"
    );
    assert_eq!(
        eval(
            "print(Object.prototype.toString.call(new Map()),\n\
                    Object.prototype.toString.call(new Set()))"
        ),
        "[object Map] [object Set]\n"
    );
    assert_eq!(
        eval(
            "var s = new Set(['a']); var out = [];\n\
              s.forEach(function (v, k) { out.push(v === k) });\n\
              print(out.join(','))"
        ),
        "true\n"
    );
}

#[test]
fn regexp_character_class_set_algebra() {
    // `v` mode replaces the flat range list with a real set algebra: nested classes,
    // intersection and subtraction.
    assert_eq!(
        eval("print('aAbBcC'.replace(/[[a-c]&&B]/gvi, 'X'))"),
        "aAXXcC\n"
    );
    assert_eq!(
        eval("print('aAbBcC'.replace(/[[a-c]--B]/gvi, 'X'))"),
        "XXbBXX\n"
    );
    // `\q{…}` makes a set of *strings*: a member may be two characters long, so matching it
    // consumes two and the alternation is tried longest-first.
    assert_eq!(
        eval("print('abcAbC'.replace(/[\\q{BC|A}]/gvi, 'X'))"),
        "XXXX\n"
    );
    assert_eq!(
        eval("print('abcAbC'.replace(/[\\q{BC|A}--a]/gvi, 'X'))"),
        "aXAX\n"
    );
    // `&&` and `--` cannot be mixed at one level, and `-` must be escaped.
    assert!(throws("new RegExp('[[a-c]&&B--a]', 'v')").starts_with("SyntaxError"));
    // A range is still a range, but a lone `-` has to be escaped — that is what makes `--`
    // unambiguous as the subtraction operator.
    assert_eq!(eval("print(/[a-z]/v.test('m'))"), "true\n");
    assert!(throws("new RegExp('[-]', 'v')").starts_with("SyntaxError"));
    assert!(throws("new RegExp('[a-]', 'v')").starts_with("SyntaxError"));
}

#[test]
fn regexp_u_and_v_disagree_about_negated_properties() {
    // Under `i`, `u` negates per case variant — `a` canonicalises to the non-lowercase `A` —
    // while `v` case-closes the set first and only then complements it.
    assert_eq!(
        eval("print(/\\P{Lower}/ui.test('a'), /\\P{Lower}/vi.test('a'))"),
        "true false\n"
    );
    assert_eq!(
        eval(
            "print('aAbBcC#4'.replace(/\\P{Lower}/gui, 'X'), 'aAbBcC#4'.replace(/\\P{Lower}/gvi, 'X'))"
        ),
        "XXXXXXXX aAbBcCXX\n"
    );
    // …so the double negation `[^\P{Lower}]` means "lowercase letters" in `v`.
    assert_eq!(
        eval("print('aAbBcC#4'.replace(/[^\\P{Lower}]/gvi, 'X'))"),
        "XXXXXX#4\n"
    );
    // A property escape inside a class works in `u` as well.
    assert_eq!(
        eval("print(/[\\p{Lower}]/u.test('a'), /[\\p{Lower}]/u.test('A'))"),
        "true false\n"
    );
}

#[test]
fn regexp_code_point_escapes_and_code_unit_offsets() {
    // `\u{…}` is the strict-grammar spelling of a code point; without `u` it is the letter
    // `u` followed by a quantifier, which is the Annex B reading.
    assert_eq!(
        eval("print(/\\u{10000}/u.test('\\u{10000}'), /\\u{2}/.test('uu'))"),
        "true true\n"
    );
    assert_eq!(eval("print(/\\u{2}/.source)"), "\\u{2}\n");
    // `index`, `lastIndex` and the `d` flag's pairs all count UTF-16 code *units*, so an
    // astral match spans two.
    assert_eq!(
        eval("var m = /\\u{10000}/u.exec('a\\u{10000}'); print(m.index, m[0].length)"),
        "1 2\n"
    );
    assert_eq!(
        eval("var m = /\\u{10000}/vgd.exec('\\u{10000}_'); print(m.indices[0].join(','))"),
        "0,2\n"
    );
    // A `lastIndex` inside a surrogate pair belongs to the character containing it, which is
    // the same as rounding down to a code point boundary.
    assert_eq!(
        eval("var a = /(?:)/gu; a.lastIndex = 1; a.exec('\\u{1F600}'); print(a.lastIndex)"),
        "0\n"
    );
}

#[test]
fn a_sets_default_iterator_yields_values_not_entries() {
    // A `Map` iterates `[key, value]` pairs and a `Set` iterates its values. Wiring both
    // to `entries` made `[...new Set([3])]` produce `[[3, 3]]` — one pair — which reads
    // like a working iterator until you look at the elements.
    assert_eq!(
        eval(
            r#"
print([...new Set([3])].join());
print([...new Set([1,2,2,3])].join());
for (const v of new Set(["a"])) print("v:" + v);
print([...new Map([["k", 1]])].join("|"));
"#
        ),
        "3\n1,2,3\nv:a\nk,1\n"
    );
}

#[test]
fn array_from_reads_an_iterable_not_only_an_array_like() {
    // A `Map` and a `Set` have no `length`, so an array-like-only reader answered `[]`
    // for both — the wrong answer rather than an error.
    assert_eq!(
        eval(
            r#"
print(JSON.stringify(Array.from(new Set([1,2]))));
print(JSON.stringify(Array.from(new Map([[1,2]]))));
print(JSON.stringify(Array.from("ab")));
print(JSON.stringify(Array.from([1,2])));
print(JSON.stringify(Array.from({length: 2, 0: "x", 1: "y"})));
print(JSON.stringify(Array.from(new Set([1,2]), v => v * 10)));
"#
        ),
        "[1,2]\n[[1,2]]\n[\"a\",\"b\"]\n[1,2]\n[\"x\",\"y\"]\n[10,20]\n"
    );
}

#[test]
fn function_name_length_and_prototype_have_the_spec_attributes() {
    // Every one of these was `configurable: false` — derived from `writable`, a
    // derivation that is right for a built-in method and wrong for these three shapes.
    // Roughly five hundred conformance tests depended on it, spread over every built-in,
    // because `Object.assign`, `bind` and every `defineProperty(f, "length", …)` need to
    // be able to redefine them.
    let descriptor = |expr: &str| {
        value(&format!(
            r#"var d = Object.getOwnPropertyDescriptor({expr});
               d === undefined ? "absent" : [d.writable, d.enumerable, d.configurable].join(",")"#
        ))
    };
    // `{writable: false, enumerable: false, configurable: true}` for name and length.
    let pairs = [
        ("(function f(a){})", "name"),
        ("(function f(a){})", "length"),
        ("(function(){})", "name"),
        ("(()=>{})", "name"),
        ("(()=>{})", "length"),
        ("(class C{})", "name"),
        ("Object", "name"),
        ("Object", "length"),
        ("Array.prototype.map", "name"),
        ("Array.prototype.map", "length"),
        ("(function f(a){}).bind(null)", "name"),
        ("(function f(a){a}).bind(null)", "length"),
        (
            "Object.getOwnPropertyDescriptor({get x(){}}, 'x').get",
            "name",
        ),
    ];
    for (object, key) in pairs {
        assert_eq!(
            descriptor(&format!("{object}, \"{key}\"")),
            "false,false,true",
            "{object}.{key}"
        );
    }
    // An anonymous function's name is present and empty, not absent.
    assert_eq!(value("(function(){}).name"), "");
    assert_eq!(value("(()=>{}).name"), "");
    assert_eq!(value("(class {}).name"), "");
    // A user function's `prototype` is writable but *not* configurable, and a built-in
    // constructor's is neither.
    assert_eq!(
        descriptor("(function f(){}), \"prototype\""),
        "true,false,false"
    );
    assert_eq!(descriptor("Object, \"prototype\""), "false,false,false");
    assert_eq!(value("delete (function f(){}).prototype"), "false");
    // NamedEvaluation still names an anonymous class after its binding.
    assert_eq!(value("var x = class {}; x.name"), "x");
    assert_eq!(value("var x = class {}; typeof x"), "function");
}

#[test]
fn array_methods_are_generic_over_array_likes_and_read_the_receiver_lazily() {
    // Every line here was wrong: the receiver was copied up front (so the third callback
    // argument was an impostor and a callback that deleted an element still saw it),
    // holes were dropped from `map`'s result, a primitive receiver was not boxed, and an
    // absurd `length` looped instead of being refused.
    assert_eq!(
        eval(
            r#"
var o = {length: 2, 0: 1, 1: 2};
var same = null;
Array.prototype.map.call(o, function (v, i, x) { same = x; });
print(same === o);

var a = [1, 2];
print(JSON.stringify(a.map(function (v, i, x) { if (i === 0) x[1] = 99; return v; })));
print(JSON.stringify([1,,3].map(function (x) { return x; })));
print(1 in [1,,3].map(function (x) { return x; }));
print([1,,3].includes(undefined), [1,,3].indexOf(undefined));

Boolean.prototype[0] = true;
Boolean.prototype.length = 1;
print(Array.prototype.map.call(false, function (v, i, x) {
  return x instanceof Boolean;
})[0]);

print(JSON.stringify(Object.assign({}, "ab")));
print(typeof Object.assign(1, {a: 1}));

Array.prototype[1] = 9;
var visited = [];
[1,,3].forEach(function (v) { visited.push(v); });
print(JSON.stringify(visited));
delete Array.prototype[1];

try {
  Array.prototype.map.call({length: 4294967296}, function () {});
  print("no throw");
} catch (e) { print(e.name); }
"#
        ),
        concat!(
            "true\n",
            "[1,99]\n",
            "[1,null,3]\n",
            "false\n",
            "true -1\n",
            "true\n",
            "{\"0\":\"a\",\"1\":\"b\"}\n",
            "object\n",
            "[1,9,3]\n",
            "RangeError\n",
        )
    );
}

#[test]
fn define_property_follows_validate_and_apply() {
    // `Object.defineProperties` did not exist, so "undefined is not a function" was the
    // answer to everything — including the tests that assert a TypeError, which passed by
    // accident. With it in place the validation rules had to be real.
    assert_eq!(
        eval(
            r#"
function attempt(source) {
  try { return String(eval(source)); } catch (e) { return e.name; }
}
// An omitted attribute is kept, not defaulted to false.
print(attempt("var o={a:1}; Object.defineProperty(o,'a',{value:5});" +
              "JSON.stringify(Object.getOwnPropertyDescriptor(o,'a'))"));
// A non-configurable property cannot be redefined...
print(attempt("var o={}; Object.defineProperty(o,'p',{value:1});" +
              "Object.defineProperty(o,'p',{value:2})"));
// ...but redefining it with the same value is not a change, `NaN` included.
print(attempt("var o={}; Object.defineProperty(o,'n',{value:NaN});" +
              "Object.defineProperty(o,'n',{value:NaN}); 'ok'"));
// A descriptor cannot be both a data and an accessor property.
print(attempt("Object.defineProperty({},'x',{value:1,set:function(){}})"));
// A non-extensible target refuses a new property.
print(attempt("var o=Object.preventExtensions({}); Object.defineProperty(o,'p',{value:1})"));
// An array's `length` is exotic.
var a = [1, 2, 3];
Object.defineProperty(a, "length", {value: 1});
print(a.length, a[2]);
print(attempt("Object.defineProperty([],'length',{enumerable:true})"));
var b = [1, 2, 3];
Object.defineProperty(b, "length", {writable: false});
print(Object.getOwnPropertyDescriptor(b, "length").writable);
print(attempt("Object.defineProperty(b,'3',{value:'x'})"));
print(b.hasOwnProperty("3"));
"#
        ),
        concat!(
            "{\"value\":5,\"writable\":true,\"enumerable\":true,\"configurable\":true}\n",
            "TypeError\n",
            "ok\n",
            "TypeError\n",
            "TypeError\n",
            "1 undefined\n",
            "TypeError\n",
            "false\n",
            "TypeError\n",
            "false\n",
        )
    );
}

#[test]
fn typed_arrays_are_complete_enough_to_iterate_and_transform() {
    // Every one of these was `TypeError: undefined is not a function`: `%TypedArray%` and
    // its whole method family did not exist. `map`/`filter`/`slice` answer a *view of the
    // same type* rather than an array, and `map` over `BigInt64Array` must answer BigInts.
    assert_eq!(
        eval(
            r#"
print(new Int32Array([1,2,3]).map(function (x) { return x * 2; }).join(","));
print(new Int32Array([1,2,3]).map(function (x) { return x; }).constructor.name);
print(new Int32Array([1,2,3,4]).filter(function (x) { return x % 2 === 0; }).join(","));
print([...new Int32Array([1,2,3])].join(","));
print(JSON.stringify([...new Int32Array([9,8]).keys()]));
print(new Int32Array([10,9,1]).sort().join(","));
print(new Int32Array([1,2,3]).reduce(function (a, b) { return a + b; }));
print(new Int32Array([5,6,7]).at(-1), new Int32Array([5,6,7]).findLast(function (x) { return x > 5; }));

// A BigInt view reads and writes BigInts, refuses numbers, and wraps modulo 2^64.
print(typeof new BigInt64Array(1)[0]);
var wrapped = new BigUint64Array(1);
wrapped[0] = -1n;
print(wrapped[0]);
try { new BigInt64Array([1]); print("no throw"); } catch (e) { print(e.name); }
print(new BigInt64Array([1n,-2n]).sort().join(","));

// `%TypedArray%` is the shared parent of every view constructor.
var TA = Object.getPrototypeOf(Int8Array);
print(TA.name, Object.getOwnPropertyNames(TA).join(","));
print(Int8Array.from([1,2]).join(","), Int32Array.of(3,4).join(","));
try { TA(); print("no throw"); } catch (e) { print(e.name); }

// `Symbol.iterator` wins over `length` when constructing from a source.
var iterable = {};
iterable[Symbol.iterator] = function () {
  var i = 0;
  return { next: function () { return i < 2 ? { value: ++i, done: false } : { done: true }; } };
};
print(new Int32Array(iterable).join(","));

// A derived view that is too short is refused rather than written past its end.
var s = new Int8Array(2);
s.constructor = {};
s.constructor[Symbol.species] = function () { return new Int8Array(); };
try { s.map(function () { return 0; }); print("no throw"); } catch (e) { print(e.name); }

// A detached buffer makes every method throw.
var ab = new ArrayBuffer(8);
var detached = new Int32Array(ab);
ab.transfer();
try { detached.map(function () { return 0; }); print("no throw"); } catch (e) { print(e.name); }
"#
        ),
        concat!(
            "2,4,6\n",
            "Int32Array\n",
            "2,4\n",
            "1,2,3\n",
            "[0,1]\n",
            "1,9,10\n",
            "6\n",
            "7 7\n",
            "bigint\n",
            "18446744073709551615n\n",
            "TypeError\n",
            "-2,1\n",
            "TypedArray length,name,from,of,prototype\n",
            "1,2 3,4\n",
            "TypeError\n",
            "1,2\n",
            "TypeError\n",
            "TypeError\n",
        )
    );
}

#[test]
fn array_from_and_array_index_search_honour_their_arguments() {
    // `Array.from({length: 2})` was an *empty* array — a missing index was skipped instead
    // of contributing `undefined` — which quietly shortened every source a test built with
    // `Array.from({length: n}, …)`. And the typed-array searches ignored `fromIndex`
    // entirely, so a Symbol there returned cleanly instead of throwing.
    assert_eq!(
        eval(
            r#"
print(Array.from({length: 2}).length);
print(JSON.stringify(Array.from({length: 2, 0: "x"})));
print(JSON.stringify(Array.from([1], function () { return this.v; }, {v: 9})));
print(JSON.stringify(Array.from(new Set([1,2]))));

var a = new Int32Array([1,2,3,2,1]);
print(a.indexOf(2), a.indexOf(2, 2), a.indexOf(2, -2));
print(a.lastIndexOf(2), a.lastIndexOf(2, 2), a.lastIndexOf(2, -2));
print(a.includes(1, 2), a.includes(1, -1), a.includes(1, Infinity));
print(a.indexOf(1, Infinity), a.lastIndexOf(1, -Infinity));
try { a.includes(1, Symbol()); print("no throw"); } catch (e) { print(e.name); }
"#
        ),
        concat!(
            "2\n",
            "[\"x\",null]\n",
            "[9]\n",
            "[1,2]\n",
            "1 3 3\n",
            "3 1 3\n",
            "true true false\n",
            "-1 -1\n",
            "TypeError\n",
        )
    );
}

#[test]
fn array_callbacks_receive_their_this_arg_and_wrapped_strings_have_length() {
    // Two independent root causes behind one batch of failures:
    //
    // * Every callback-taking `Array.prototype` method passed `undefined` to `[[Call]]`
    //   instead of the second argument. Invisible in `arr.map(f)`, wrong in `arr.map(f, x)`
    //   — and 159 test262 files do nothing but `assert(this === thisArg)` inside one.
    //   `reduce`/`reduceRight` are the exception: their second argument is the initial
    //   accumulator, so they keep passing `undefined`.
    // * `new String(x)` filled only `_value`, never `length` or the index properties, so
    //   the box was an array-like of length 0. `ToObject` on a *primitive* had the right
    //   shape, so the two paths had drifted apart.
    assert_eq!(
        eval(
            r#"
var arg = {tag: "arg"};
var seen = [];
[1].forEach(function () { seen.push(this); }, arg);
[1].map(function () { seen.push(this); }, arg);
[1].filter(function () { seen.push(this); }, arg);
[1].some(function () { seen.push(this); }, arg);
[1].every(function () { seen.push(this); }, arg);
[1].find(function () { seen.push(this); }, arg);
[1].findIndex(function () { seen.push(this); }, arg);
[1].findLast(function () { seen.push(this); }, arg);
[1].findLastIndex(function () { seen.push(this); }, arg);
[1].flatMap(function () { seen.push(this); return []; }, arg);
print(seen.length, seen.every(function (value) { return value === arg; }));
// `reduce`'s second argument is the accumulator, not a `thisArg`, so the callback's
// `this` stays `undefined` — which sloppy mode then coerces to the global object.
print([1].reduce(function () { return this === this; }, 0, arg));

var boxed = new String("ab");
print(boxed.length, boxed[0], JSON.stringify(Object.keys(boxed)));
print(Array.prototype.every.call(boxed, function (v, i, o) {
  return o instanceof String && !(o[Symbol.iterator] === undefined);
}));
print(new String("\u{1D11E}").length);
"#
        ),
        concat!(
            "10 true\n",
            "true\n",
            "2 a [\"0\",\"1\"]\n",
            "true\n",
            "2\n",
        )
    );
}

#[test]
fn array_search_and_change_by_copy_follow_their_index_rules() {
    // `lastIndexOf` ignored `fromIndex` outright, so `[1,2,3].lastIndexOf(3, 1)` answered
    // `2` instead of `-1`; an explicit `undefined` is `ToIntegerOrInfinity(undefined)` = 0,
    // which is *not* the same as the argument being absent. The missing methods
    // (`copyWithin`, `with`, `toReversed`, `toSorted`, `toSpliced`) then had to write to
    // the receiver rather than a copy, and `copyWithin` turns a copied hole into a
    // *deleted* property.
    assert_eq!(
        eval(
            r#"
var target = {};
print([0, target, true].lastIndexOf(target, 1.5));
print([0, true, target].lastIndexOf(target, 1.5));
print([1, 2, 3].lastIndexOf(3, 1), [1, 2, 3].lastIndexOf(1, 2));
print([1, 2, 1].lastIndexOf(2, undefined), [1, 2, 1].lastIndexOf(1));
print([0, 1, 1].lastIndexOf(1, "1"), [0, 1, 1].lastIndexOf(1, "one"));

var holes = [0, 1, , , 1];
holes.copyWithin(0, 1, 4);
print(holes.length, holes[0], holes[4], holes.hasOwnProperty(1), holes.hasOwnProperty(2));

print([0, 1, 2, 3].copyWithin(1, undefined).join(","));
print(Array.prototype.copyWithin.call(true) instanceof Boolean);

print([0,,2,,4].with(2, 6).join("|"));
print([1, 2, 3].toReversed().join(","));
print([1, 2, 3].toSpliced(0, 1).join(","));
print([3,,1].toSorted().join("|"));
print([1, 2, 3].with(-1, 9).join(","));
try { [1, 2, 3].with(3, 9); } catch (e) { print(e.name); }
print([1,2,3].findLast(function (v) { return v < 3; }), [1,2,3].findLastIndex(function (v) { return v < 3; }));

print(Array.prototype[Symbol.unscopables].with, Array.prototype[Symbol.unscopables].at);
print(Object.getPrototypeOf(Array.prototype[Symbol.unscopables]));
"#
        ),
        concat!(
            "1\n",
            "-1\n",
            "-1 0\n",
            "-1 2\n",
            "1 -1\n",
            "5 1 1 false false\n",
            "0,0,1,2\n",
            "true\n",
            "0||6||4\n",
            "3,2,1\n",
            "2,3\n",
            "1|3|\n",
            "1,2,9\n",
            "RangeError\n",
            "2 1\n",
            "undefined true\n",
            "null\n",
        )
    );
}

#[test]
fn namespaced_builtins_carry_their_tostring_tag() {
    // `Object.prototype.toString.call(Math)` was `[object Object]`: none of `Math`, `JSON`
    // or `Reflect` had a `@@toStringTag`. That single omission is what a run of
    // `Array.prototype` tests check from *inside* a callback applied to `Math` and `JSON`,
    // so it showed up as a dozen `map`/`filter`/`every` failures with no array bug at all.
    // The tag is a *data* property — an accessor reports `writable: undefined` and fails
    // `verifyProperty`.
    assert_eq!(
        eval(
            r#"
print(Object.prototype.toString.call(Math), Object.prototype.toString.call(JSON));
print(Object.prototype.toString.call(Reflect));
print(Math[Symbol.toStringTag], typeof Math[Symbol.toStringTag]);
print(Object.getOwnPropertyDescriptor(Math, Symbol.toStringTag).writable);
Math.length = 1; Math[0] = 1;
print(JSON.stringify(Array.prototype.map.call(Math, function (v, i, o) {
  return Object.prototype.toString.call(o) === "[object Math]";
})));
"#
        ),
        concat!(
            "[object Math] [object JSON]\n",
            "[object Reflect]\n",
            "Math string\n",
            "false\n",
            "[true]\n",
        )
    );
}

#[test]
fn generator_return_and_throw_run_finally_blocks() {
    // `it.return()` is a `return` from the body's point of view, so every enclosing
    // `finally` has to run before the generator finishes. It emitted `return_async`
    // directly, which ended the generator and skipped the cleanup entirely — the thing
    // `for…of` and resource disposal rely on.
    assert_eq!(
        eval(
            r#"
function count(fn) { var n = 0; fn(function () { n++; }); return n; }

var a = count(function (bump) {
  var g = (function* () { try { yield 1; } finally { bump(); } })();
  g.next(); g.return();
});
var b = count(function (bump) {
  var g = (function* () { try { yield 1; yield 2; } finally { bump(); } })();
  g.next(); g.next(); g.next();          // runs to the end naturally
});
var c = count(function (bump) {
  var g = (function* () { try { yield 1; } catch (e) { bump(); } })();
  g.next(); g.throw(new Error("x"));
});
print(a, b, c);

// A tail call to a generator must not inherit the caller's frame: that made the first
// `yield` report "a generator body ran as an ordinary call".
function makeGenerator() { return (function* () { yield 7; })(); }
print(JSON.stringify(makeGenerator().next()));
"#
        ),
        concat!("1 1 1\n", "{\"value\":7,\"done\":false}\n"),
    );
}

#[test]
fn array_from_async_is_a_real_async_function() {
    // `fromAsync` is written in JavaScript and compiled at *build* time (see
    // `scripts/gen-builtin-bytecode.py`), because it is
    // specified as an *async* function: it must answer a promise even when `mapfn` is not
    // callable, and each mapped value is awaited exactly once per iteration.
    assert_eq!(
        eval(
            r#"
print(typeof Array.fromAsync, Array.fromAsync.length, Array.fromAsync.name);
print(Object.getPrototypeOf(Array.fromAsync) === Function.prototype);
print(Object.getOwnPropertyDescriptor(Array.fromAsync, "prototype") === undefined);

// Sequenced, not concurrent: several `fromAsync` calls interleave their microtasks, so
// the order they print in is a property of the queue rather than of the method.
(async function () {
  print("iterable", (await Array.fromAsync([1, 2, 3])).join());
  print("arraylike", (await Array.fromAsync({length: 2, 0: 4, 1: 5})).join());
  print("mapped", (await Array.fromAsync([1, 2], function (v) { return v * 10; })).join());

  try {
    await Array.fromAsync([], null);
    print("BUG: fulfilled");
  } catch (e) {
    print("bad mapfn", e.name);
  }

  // A thenable's `then` runs once per element.
  var awaited = 0;
  await Array.fromAsync([1, 2], function (v) {
    return { then: function (resolve) { awaited++; resolve(v); } };
  });
  print("awaited", awaited);

  // A rejecting thenable closes the source iterator, so its `finally` runs.
  var closed = false;
  function* source() {
    try { yield { then: function (_, reject) { reject(new Error("no")); } }; }
    finally { closed = true; }
  }
  try {
    await Array.fromAsync(source());
    print("BUG: fulfilled");
  } catch (e) {
    print("rejected", e.message, closed);
  }
})();
"#
        ),
        concat!(
            "function 1 fromAsync\n",
            "true\n",
            "true\n",
            "iterable 1,2,3\n",
            "arraylike 4,5\n",
            "mapped 10,20\n",
            "bad mapfn TypeError\n",
            "awaited 2\n",
            "rejected no true\n",
        )
    );
}

#[test]
fn internal_slots_are_invisible_and_wrappers_are_branded() {
    // The engine keeps `[[Value]]`, `[[Class]]` and `[[DateValue]]` in properties on the
    // object. As string keys they showed up in `Object.getOwnPropertyNames`, which is a
    // property the language does not define — and copying them (as
    // `Object.create(null, props)` does) hit an internal name that is not writable.
    assert_eq!(
        eval(
            r#"
print(Object.getOwnPropertyNames(new Error("t")).join());
print(Object.getOwnPropertyNames(new Number(1)).join(), "|");
print(Object.getOwnPropertyNames(new Date(0)).join(), "|");
print(Object.getOwnPropertyNames(new String("ab")).join());

// A brand check, not a coercion.
var boxed = new String("x");
boxed.valueOf = Boolean.prototype.valueOf;
try { boxed.valueOf(); print("BUG: no throw"); } catch (e) { print("string box", e.name); }
try { Number.prototype.valueOf.call(boxed); print("BUG: no throw"); } catch (e) {
  print("number brand", e.name);
}

// The three prototypes are wrappers of their own type holding the empty value.
print(Boolean.prototype.valueOf(), Number.prototype.valueOf(),
      JSON.stringify(String.prototype.valueOf()));

// `Function.prototype` is a function, so it has the two own data properties — which is
// what `delete f.length` falls through to.
print(Function.prototype.length, JSON.stringify(Function.prototype.name));
var f = function (a, b) {};
delete f.length;
print(f.length);
print([].constructor === Array, (function () {}).length);

// A Symbol argument to a numeric conversion raises `TypeError`, not a range complaint.
try { (1.5).toPrecision(Symbol()); } catch (e) { print("precision", e.name); }
try { (1).toString(Symbol()); } catch (e) { print("radix", e.name); }
print((1.5).toFixed(1), (255).toString(16));
"#
        ),
        concat!(
            // `stack` is no longer an own property: it is an accessor on `Error.prototype`
            // (see CHANGELOG v0.16.1), so a fresh error owns only `message`. The
            // reference agrees — `Object.getOwnPropertyNames(new Error("t"))` is
            // `[ "message" ]` — and this expectation had been recording the old shape.
            "message\n",
            " |\n",
            " |\n",
            "0,1,length\n",
            "string box TypeError\n",
            "number brand TypeError\n",
            "false 0 \"\"\n",
            "0 \"\"\n",
            "0\n",
            "true 0\n",
            "precision TypeError\n",
            "radix TypeError\n",
            "1.5 ff\n",
        )
    );
}

#[test]
fn array_length_and_index_beyond_i32_survive_the_trip_out() {
    // `Value::Int` is an `i32`, and an array's `length` may legitimately reach `2^32-1`,
    // so every place that cast was wrong: `Object.defineProperty(a, "length", …)` reported
    // `-1`, `a.length` reported `-1`, and — worst — an array *index* came back truncated,
    // so `a.indexOf(x)` at index `2^32-2` answered `-2`.
    //
    // The index half is only reachable through an array-like, because a real array stores a
    // dense `Vec<Value>` and an index that large would need 68 GB. That is a separate,
    // recorded limitation; what this pins down is the arithmetic on the way out.
    //
    // `findIndex` is deliberately absent: it scans forward from 0, so a length of `2^32` is
    // 4 billion `[[Get]]`s — spec-mandated, and the reason the conformance tests that care
    // about huge lengths all use `findLast`/`lastIndexOf`, which search downwards.
    assert_eq!(
        eval(
            r#"
var like = {length: 4294967296, 4294967294: "x", 4294967295: "y"};
print(like.length);
print(Array.prototype.lastIndexOf.call(like, "x", 4294967295));
print(Array.prototype.indexOf.call(like, "y", 4294967294));

var big = [];
big.length = 4294967295;
print(big.length, Object.getOwnPropertyDescriptor(big, "length").value);
print([1, 2, 3].length, [1, 2, 3].indexOf(2), [1, 2, 3].lastIndexOf(1));
"#
        ),
        concat!(
            "4294967296\n",
            "4294967294\n",
            "4294967295\n",
            "4294967295 4294967295\n",
            "3 1 0\n",
        )
    );
}

#[test]
fn data_view_reads_and_writes_bytes_at_any_offset() {
    // `DataView` did not exist at all — all 520 conformance cases were `ReferenceError`.
    // Its distinguishing feature against a typed array is that the width and byte offset are
    // named per access, so alignment never matters and endianness is per call.
    assert_eq!(
        eval(
            r#"
var ab = new ArrayBuffer(16);
var dv = new DataView(ab);
print(dv.byteOffset, dv.byteLength, dv.buffer === ab);
print(Object.prototype.toString.call(dv));

var partial = new DataView(ab, 4);
print(partial.byteOffset, partial.byteLength);
var sized = new DataView(ab, 4, 8);
print(sized.byteOffset, sized.byteLength);

// Big-endian by default, little-endian on request.
var order = new DataView(new ArrayBuffer(4));
order.setUint32(0, 0x01020304);
print([...new Uint8Array(order.buffer)].join(","));
order.setUint32(0, 0x01020304, true);
print([...new Uint8Array(order.buffer)].join(","));

var nums = new DataView(new ArrayBuffer(8));
nums.setInt16(0, -2);
print(nums.getInt16(0, true), nums.getInt16(0, false));
nums.setFloat64(0, Math.PI);
print(nums.getFloat64(0));
nums.setBigInt64(0, -1n);
print(String(nums.getBigInt64(0)), String(nums.getBigUint64(0)));

// Bounds are enforced per access, not per view.
var small = new DataView(new ArrayBuffer(2));
try { small.getInt32(0); print("no throw"); } catch (e) { print(e.name); }
try { new DataView(ab, 4, 100); print("no throw"); } catch (e) { print(e.name); }
try { new DataView(new ArrayBuffer(8), Symbol()); print("no throw"); } catch (e) { print(e.name); }
// A detached buffer makes reads throw but keeps the properties readable.
var gone = new DataView(new ArrayBuffer(8));
gone.buffer.transfer();
print(gone.byteLength);
try { gone.getInt8(0); print("no throw"); } catch (e) { print(e.name); }
"#
        ),
        concat!(
            "0 16 true\n",
            "[object DataView]\n",
            "4 12\n",
            "4 8\n",
            "1,2,3,4\n",
            "4,3,2,1\n",
            "-257 -2\n",
            "3.141592653589793\n",
            "-1 18446744073709551615\n",
            "RangeError\n",
            "RangeError\n",
            "TypeError\n",
            "0\n",
            "TypeError\n",
        )
    );
}

#[test]
fn reflect_construct_honours_new_target_and_native_constructors_order_their_checks() {
    // `Reflect.construct`'s third argument was dropped entirely, so `new.target.prototype`
    // never decided the prototype. Fixing that exposed the next layer: a native constructor
    // built its instance *before* validating its arguments, so `new Promise(nonCallable)`
    // and `new DataView(detached, …)` read a `prototype` getter they should not have
    // reached. Both halves are asserted here because each hid the other.
    assert_eq!(
        eval(
            r#"
function newTarget() {}
var proto = {};
newTarget.prototype = proto;

function C() {}
print(Object.getPrototypeOf(Reflect.construct(C, [], newTarget)) === proto);
print(Object.getPrototypeOf(Reflect.construct(C, [])) === C.prototype);
print(Object.getPrototypeOf(Reflect.construct(ArrayBuffer, [8], newTarget)) === proto);

// A `prototype` that is not an object falls back to the callee's own.
var bad = function () {};
bad.prototype = 1;
print(Object.getPrototypeOf(Reflect.construct(C, [], bad)) === C.prototype);

// A throwing `prototype` getter must not be reached when an argument is already invalid.
var angry = (function () {}).bind();
Object.defineProperty(angry, "prototype", {
  get: function () { throw new Error("prototype read too early"); },
});
try { Reflect.construct(Promise, [], angry); print("no throw"); }
catch (e) { print(e.name); }
"#
        ),
        "true\ntrue\ntrue\ntrue\nTypeError\n"
    );
}

#[test]
fn only_constructors_have_a_construct_method() {
    // §7.2.4 `IsConstructor`. Being callable is not the same property: an arrow function,
    // a generator, an async function, a class method and a plain object method are all
    // callable and none of them may be used with `new`. Deriving `[[Construct]]` from
    // `is_callable` made `new (Array.prototype.map)` build an object out of nothing.
    assert_eq!(
        eval(
            r#"
function isCtor(f) { try { Reflect.construct(function () {}, [], f); return true } catch (e) { return false } }
print(isCtor(Array.prototype.map), isCtor(Object.keys), isCtor(JSON.stringify), isCtor(Math.max));
print(isCtor(Object), isCtor(Array), isCtor(Map), isCtor(Error), isCtor(Proxy));
print(isCtor(1), isCtor({}), isCtor(null));
function plain() {}
print(isCtor(plain), isCtor(class {}), isCtor(() => 1), isCtor(function* () {}), isCtor(async function () {}));
var object = { method() {} };
class Klass { method() {} }
print(isCtor(object.method), isCtor(Klass.prototype.method), isCtor(Klass));
print(isCtor(plain.bind(null)), isCtor((() => 1).bind(null)));
print(isCtor(Symbol), isCtor(BigInt));
"#
        ),
        "false false false false\n\
         true true true true true\n\
         false false false\n\
         true true false false false\n\
         false false true\n\
         true false\n\
         true true\n"
    );
}

#[test]
fn new_on_a_non_constructor_names_it() {
    // The message matters: test262 asserts on the class, and users read the name.
    assert_eq!(
        eval(
            r#"
function kind(f) { try { f(); return "no throw" } catch (e) { return e.constructor.name + ": " + e.message } }
function named() {}
print(kind(() => new named()));
print(kind(() => new (() => 1)()));
print(kind(() => new (function* G() {})()));
print(kind(() => new (async function A() {})()));
print(kind(() => new Symbol()));
print(kind(() => new BigInt(1)));
print(kind(() => new named()));
"#
        ),
        "no throw\n\
         TypeError:  is not a constructor\n\
         TypeError: G is not a constructor\n\
         TypeError: A is not a constructor\n\
         TypeError: Symbol is not a constructor\n\
         TypeError: BigInt is not a constructor\n\
         no throw\n"
    );
}

#[test]
fn math_refuses_a_bigint_instead_of_answering_nan() {
    // `Value::to_number` is total and answers `NaN`, which is fine for the operators (they
    // check the bigint themselves) and wrong for every `ToNumber` caller: `Math.max(1n)`
    // is a `TypeError`, and answering `NaN` made it silently wrong for a whole milestone.
    assert_eq!(
        eval(
            r#"
function kind(f) { try { f(); return "no throw" } catch (e) { return e.constructor.name } }
print(kind(() => Math.max(1n)), kind(() => Math.min(1n)), kind(() => Math.abs(1n)));
print(kind(() => Math.sqrt(1n)), kind(() => Math.pow(1n, 2)), kind(() => Math.hypot(1n)));
print(kind(() => Math.sign(1n)), kind(() => Math.imul(1n, 2)), kind(() => Math.clz32(1n)));
print(kind(() => Math.fround(1n)), kind(() => Math.sumPrecise([1n])));
print(kind(() => Math.max(Symbol())));
print(Math.max(1, 2), Math.max(), 1 / Math.min(0, -0));
"#
        ),
        "TypeError TypeError TypeError\n\
         TypeError TypeError TypeError\n\
         TypeError TypeError TypeError\n\
         TypeError TypeError\n\
         TypeError\n\
         2 -Infinity -Infinity\n"
    );
}

#[test]
fn number_refuses_a_symbol_but_accepts_a_bigint() {
    // The one asymmetry in `ToNumber`: §21.1.1.1 makes `Number(1n)` return `1`, while
    // `Number(Symbol())` is a `TypeError` — so the BigInt special case cannot be dropped
    // in favour of `ToNumber`, and the Symbol case cannot be left to `to_number`'s `NaN`.
    assert_eq!(
        eval(
            r#"
function kind(f) { try { return String(f()) } catch (e) { return e.constructor.name } }
print(kind(() => Number(1n)), kind(() => Number()), kind(() => Number(true)));
print(kind(() => Number(Symbol())), kind(() => Number(Object(Symbol()))));
"#
        ),
        "1 0 1\nTypeError TypeError\n"
    );
}

#[test]
fn iterator_helpers_are_lazy_and_chainable() {
    // The defining property of the API: `take` on an infinite generator has to terminate,
    // which is only possible if nothing runs until `next` is called.
    assert_eq!(
        eval(
            r#"
function* naturals() { let i = 0; while (true) yield i++; }
print(JSON.stringify(naturals().take(3).toArray()));
print(JSON.stringify([1, 2, 3, 4].values().map(x => x * 2).filter(x => x > 4).toArray()));
print(JSON.stringify([1, 2, 3, 4, 5].values().drop(3).toArray()));
print(JSON.stringify([[1, 2], [3]].values().flatMap(x => x).toArray()));
print(JSON.stringify([1, 2, 3].values().reduce((a, b) => a + b, 10)));
print(JSON.stringify([1, 2, 3, 4].values().chunks(3).toArray()));
print(JSON.stringify([1, 2, 3, 4].values().windows(3).toArray()));
print(JSON.stringify([1, 2].values().join("-")), [1, 2].values().includes(2));
print(JSON.stringify([1, 2, 3].values().map((v, i) => i).toArray()));
"#
        ),
        "[0,1,2]\n[6,8]\n[4,5]\n[1,2,3]\n16\n[[1,2,3],[4]]\n[[1,2,3],[2,3,4]]\n\"1-2\" true\n[0,1,2]\n"
    );
}

#[test]
fn an_iterator_is_not_the_same_as_an_iterable() {
    // `Iterator` may be subclassed but not instantiated, `Iterator.from` returns an
    // existing iterator untouched, and a bare `{next}` counts as an iterator even without
    // `Symbol.iterator`. All three are easy to get backwards.
    assert_eq!(
        eval(
            r#"
function kind(f) { try { f(); return "no throw" } catch (e) { return e.constructor.name + ": " + e.message } }
class Sub extends Iterator {}
print(Object.getPrototypeOf(new Sub()) === Sub.prototype);
print(kind(() => new Iterator()));
print(kind(() => Iterator()));
const existing = [1].values();
print(Iterator.from(existing) === existing);
print(JSON.stringify(Iterator.from("ab").toArray()));
print(JSON.stringify(Iterator.from({ next() { return { done: true }; } }).toArray()));
print(kind(() => Iterator.from(1)));
print(JSON.stringify(Iterator.concat([1], [2]).toArray()));
print(JSON.stringify(Iterator.zip([[1, 2], [3, 4]]).toArray()));
print(JSON.stringify(Iterator.zip([[1, 2, 3], [4, 5]], { mode: "longest" }).toArray()));
print(JSON.stringify(Iterator.zipKeyed({ a: [1], b: [2] }).toArray()));
print(kind(() => Iterator.zip([[1, 2], [3]], { mode: "strict" }).toArray()));
"#
        ),
        "true\nTypeError: abstract class not constructable\nTypeError: constructor requires 'new'\n\
         true\n[\"a\",\"b\"]\n[]\nTypeError: not an object\n[1,2]\n[[1,3],[2,4]]\n\
         [[1,4],[2,5],[3,null]]\n[{\"a\":1,\"b\":2}]\n\
         TypeError: iterators have different lengths\n"
    );
}

#[test]
fn object_create_applies_its_properties_argument() {
    // `Object.create(proto, props)` used to drop `props` on the floor: the object came out
    // empty. Five test262 cases in the Iterator area alone build a null-prototype
    // properties bag that way.
    assert_eq!(
        eval(
            r#"
const o = Object.create(null, {
  a: { value: 1, enumerable: true },
  b: { get() { return 2; }, enumerable: true },
  c: { value: 3, enumerable: false },
});
print(Object.getPrototypeOf(o) === null);
print(Object.keys(o).join(","), Object.getOwnPropertyNames(o).join(","));
print(o.a, o.b);
const plain = Object.create(Object.prototype, { x: { value: 9 } });
print(plain.x, Object.getPrototypeOf(plain) === Object.prototype);
"#
        ),
        "true\na,b a,b,c\n1 2\n9 true\n"
    );
}

#[test]
fn define_property_keeps_an_accessor_whole() {
    // A descriptor that only names `enumerable` must leave an accessor an accessor: the
    // property used to be converted to a data property and its value blanked. And a
    // descriptor that names *one* half must keep the other.
    assert_eq!(
        eval(
            r#"
const o = {};
Object.defineProperty(o, "e", { get() { return "ve"; }, configurable: true });
Object.defineProperty(o, "e", { enumerable: true });
print(o.e, typeof Object.getOwnPropertyDescriptor(o, "e").get, o.propertyIsEnumerable("e"));

let stored = 1;
const p = {};
Object.defineProperty(p, "x", { get() { return stored; }, set(v) { stored = v; }, configurable: true });
Object.defineProperty(p, "x", { set(v) { stored = v * 10; } });
p.x = 3;
print(p.x);
"#
        ),
        "ve function true\n30\n"
    );
}

#[test]
fn a_property_name_is_only_set_on_a_function() {
    // `NamedEvaluation` applies to anonymous *functions*, never to whatever happens to sit
    // on the right-hand side. Renaming plain objects was how a `zipKeyed` result object
    // acquired an extra `name` property, and it happened through `Object.defineProperty`
    // too, which has no `NamedEvaluation` at all.
    assert_eq!(
        eval(
            r#"
const value = {};
Object.defineProperty({}, "value", { value });
print(value.name === undefined);
const other = {};
({ key: other });
print(other.name === undefined);
print(({ m: function () {} }).m.name, ({ n: class {} }).n.name, ({ p: () => 1 }).p.name);
"#
        ),
        "true\ntrue\nm n p\n"
    );
}

#[test]
fn reflect_keys_stay_symbols_and_propagate_errors() {
    // `Reflect.get`/`set`/`has` coerced the key with `ToString`, so every symbol key read
    // as `""` — which made a Proxy's `get` trap look like it returned `undefined`, because
    // `proxy_get` forwards through `Reflect.get`. `has` also ignored the prototype chain.
    assert_eq!(
        eval(
            r#"
const s = Symbol.iterator;
const o = { [s]: 1, a: 2 };
print(Reflect.get(o, s), Reflect.has(o, s), Reflect.has({}, "toString"));
Reflect.set(o, s, 7);
print(o[s]);
const p = new Proxy(o, { get: (t, k, r) => Reflect.get(t, k, r) });
print(typeof p[s]);
function kind(f) { try { f(); return "no throw" } catch (e) { return "threw" } }
const bad = { toString() { throw new Error("boom"); } };
print(kind(() => Reflect.get({}, bad)), kind(() => Reflect.set({}, bad, 1)), kind(() => Reflect.has({}, bad)));
"#
        ),
        "1 true true\n7\nnumber\nthrew threw threw\n"
    );
}

#[test]
fn object_ships_the_apis_scripts_reach_for() {
    // `hasOwn`, `getOwnPropertyDescriptors`, `groupBy` and the Annex B
    // `__defineGetter__` family were all absent — 94 test262 cases failed with
    // "undefined is not a function" before they existed.
    assert_eq!(
        eval(
            r#"
print(Object.hasOwn({a: 1}, "a"), Object.hasOwn({}, "toString"), Object.hasOwn("ab", "0"));
print(JSON.stringify(Object.getOwnPropertyDescriptors({a: 1}).a));
print(JSON.stringify(Object.groupBy([1, 2, 3, 4], x => (x % 2 ? "odd" : "even"))));
print(Object.getPrototypeOf(Object.groupBy([], () => 1)) === null);
print(Object.groupBy([1], () => "__proto__").__proto__[0]);

const o = {};
Object.prototype.__defineGetter__.call(o, "g", () => 7);
print(o.g, o.propertyIsEnumerable("g"));
print(typeof Object.prototype.__lookupGetter__.call(o, "g"));
print(String(Object.prototype.__lookupGetter__.call({a: 1}, "a")));
"#
        ),
        "true false true\n\
         {\"value\":1,\"writable\":true,\"enumerable\":true,\"configurable\":true}\n\
         {\"odd\":[1,3],\"even\":[2,4]}\n\
         true\n1\n7 true\nfunction\nundefined\n"
    );
}

#[test]
fn to_string_names_what_the_value_really_is() {
    // A function's tag names its kind, a BigInt is `[object BigInt]`, an arguments object
    // is `[object Arguments]`, and a proxy reports what it stands in for.
    assert_eq!(
        eval(
            r#"
function tag(v) { return Object.prototype.toString.call(v); }
print(tag(10n), tag(function () {}), tag(async function () {}));
print(tag(function* () {}), tag(async function* () {}));
print(tag(new Proxy(function* () {}, {})), tag(new Proxy(async function () {}, {})));
print(tag((function () { return arguments; })()));
print(tag(new Proxy([], {})), tag({}), tag([]));
print(JSON.stringify([...(function () { return arguments; })(1, 2)]));
"#
        ),
        "[object BigInt] [object Function] [object AsyncFunction]\n\
         [object GeneratorFunction] [object AsyncGeneratorFunction]\n\
         [object GeneratorFunction] [object AsyncFunction]\n\
         [object Arguments]\n\
         [object Array] [object Object] [object Array]\n\
         [1,2]\n"
    );
}

#[test]
fn from_entries_runs_the_iterator_protocol() {
    // It used to walk an array by index: a non-iterable answered `{}` instead of throwing,
    // a bad entry was skipped instead of refused, and the iterator was never closed.
    assert_eq!(
        eval(
            r#"
function kind(f) { try { f(); return "no throw" } catch (e) { return e.constructor.name } }
print(JSON.stringify(Object.fromEntries([["a", 1], ["b", 2]])));
print(JSON.stringify(Object.fromEntries(new Map([["a", 1]]))));
print(String(Object.fromEntries([["__proto__", 1]]).__proto__));
print(kind(() => Object.fromEntries(5)), kind(() => Object.fromEntries([1])));
let closed = false;
const iterable = {
  [Symbol.iterator]() { return this; },
  next() { return { value: 1, done: false }; },
  return() { closed = true; return {}; },
};
kind(() => Object.fromEntries(iterable));
print(closed);
"#
        ),
        "{\"a\":1,\"b\":2}\n{\"a\":1}\n1\nTypeError TypeError\ntrue\n"
    );
}

#[test]
fn an_array_length_goes_through_to_uint_32() {
    // `ArraySetLength` runs `ToUint32`, and an object yielding a fraction falls through to
    // `ToString`: `{toString: () => "2"}` is a valid length, `{valueOf: () => 2.5}` is not,
    // and `2**32` is a `RangeError` rather than a modulo.
    assert_eq!(
        eval(
            r#"
function kind(f) { try { return String(f()) } catch (e) { return e.constructor.name } }
function withLength(value) { const a = []; try { Object.defineProperty(a, "length", { value }); return a.length } catch (e) { return e.constructor.name } }
print(withLength({ toString: () => "2" }), withLength({ valueOf: () => 3 }));
print(kind(() => withLength({ valueOf: () => 2.5 })), kind(() => withLength(4294967296)));
print(kind(() => withLength(-1)), kind(() => withLength("abc")), withLength("5"));
const a = [0, 1, 2];
Object.defineProperty(a, "1", { configurable: false });
print(kind(() => Object.defineProperty(a, "length", { value: 0, writable: false })));
print(a.length, JSON.stringify(a));
"#
        ),
        "2 3\nRangeError RangeError\nRangeError RangeError 5\nTypeError\n2 [0,1]\n"
    );
}

#[test]
fn the_function_constructors_exist_and_build_their_kind() {
    // `%GeneratorFunction%` and friends are reachable through
    // `Object.getPrototypeOf(function*(){}).constructor`, and `new` on one really compiles
    // a function of that kind. Their `Symbol.toStringTag` lives on the prototype so that
    // `delete g.constructor.prototype[Symbol.toStringTag]` is observable.
    assert_eq!(
        eval(
            r#"
function tag(v) { return Object.prototype.toString.call(v); }
const G = Object.getPrototypeOf(function* () {}).constructor;
const made = new G("a", "yield a; return 1");
print(tag(made), made.name, made.length, JSON.stringify([...made(7)]));
print(G.name, G.length, function* () {} instanceof G);
const A = Object.getPrototypeOf(async function () {}).constructor;
const AG = Object.getPrototypeOf(async function* () {}).constructor;
print(A.name, A.length, tag(new A("return 1")));
print(AG.name, AG.length, tag(new AG("yield 1")));
print(tag(function* () {}));
delete G.prototype[Symbol.toStringTag];
print(tag(function* () {}));
"#
        ),
        "[object GeneratorFunction] anonymous 1 [7]\n\
         GeneratorFunction 1 true\n\
         AsyncFunction 1 [object AsyncFunction]\n\
         AsyncGeneratorFunction 1 [object AsyncGeneratorFunction]\n\
         [object GeneratorFunction]\n\
         [object Function]\n"
    );
}

/// `[[Set]]` refuses where it must, and refuses *silently* in sloppy code only.
///
/// Four clauses of §10.1.9.2, each one a case the engine used to answer differently from
/// the reference. The two that matter most are the inherited ones: an inherited read-only
/// **data** property must not be shadowed by a new own property, and an inherited
/// **accessor with no setter** must not be shadowed either. Both used to fall through to
/// `define_data_key` and create the shadow, which is a silent wrong answer to a legal
/// program — the write "succeeded" and the value the script read back was its own.
///
/// The accessor cases are also why the sloppy/strict split has to be exact: the same
/// refusal is a `TypeError` in strict code and a no-op in sloppy code.
#[test]
fn an_assignment_that_cannot_stick_refuses_the_way_the_spec_says() {
    // §10.1.9.2 step 3 — an accessor with no setter.
    assert_eq!(
        eval(
            "function t(f){ try { f(); return 'no throw' } catch (e) { return e.name } }\n\
             var own = {}; Object.defineProperty(own, 'q', { get: function () { return 4; } });\n\
             print(t(function () { (function () { 'use strict'; own.q = 9; })(); }));\n\
             own.q = 9;\n\
             print(own.q);"
        ),
        "TypeError\n4\n"
    );
    // §10.1.9.2 step 4 — an inherited non-writable data property is neither written nor
    // shadowed, in either mode.
    assert_eq!(
        eval(
            "function t(f){ try { f(); return 'no throw' } catch (e) { return e.name } }\n\
             var frozen = Object.freeze({ x: 1 });\n\
             print(t(function () { var a = Object.create(frozen);\n\
                 (function () { 'use strict'; a.x = 2; })(); }));\n\
             var b = Object.create(frozen); b.x = 2;\n\
             print(b.x, b.hasOwnProperty('x'));\n\
             var deep = Object.create(Object.create(frozen)); deep.x = 2;\n\
             print(deep.x, deep.hasOwnProperty('x'));"
        ),
        "TypeError\n1 false\n1 false\n"
    );
    // The same refusal through a class's own getter, which is the shape real code hits.
    assert_eq!(
        eval(
            "function t(f){ try { f(); return 'no throw' } catch (e) { return e.name } }\n\
             class K { get m() { return 1 } }\n\
             print(t(function () { var k = new K();\n\
                 (function () { 'use strict'; k.m = 9; })(); }));\n\
             var k2 = new K(); k2.m = 9;\n\
             print(k2.m, k2.hasOwnProperty('m'));"
        ),
        "TypeError\n1 false\n"
    );
    // An inherited *writable* property is shadowed, and an inherited setter runs.
    assert_eq!(
        eval(
            "var base = { y: 1 };\n\
             var c = Object.create(base); c.y = 5;\n\
             print(c.y, c.hasOwnProperty('y'), base.y);\n\
             var st = Object.create({ set w(v) { this._w = v * 3 } }); st.w = 2;\n\
             print(st._w);"
        ),
        "5 true 1\n6\n"
    );
}

/// An array index follows the same `[[Set]]` order as any other key: the prototype chain
/// is consulted **before** the element vector.
///
/// The element store used to run first, so a setter installed on `Array.prototype` for an
/// index was never called and the array kept an own element the reference never creates.
/// `arr[0] = 7` answered `arr[0] === 7` and `arr._s === undefined`; the reference answers
/// the opposite.
#[test]
fn an_array_index_consults_the_prototype_chain_before_the_element_vector() {
    assert_eq!(
        eval(
            "Object.defineProperty(Array.prototype, '0', {\n\
                 set: function (v) { this._s = v; },\n\
                 configurable: true,\n\
             });\n\
             var arr = []; arr[0] = 7;\n\
             print(arr._s, arr.hasOwnProperty('0'));\n\
             delete Array.prototype['0'];\n\
             var plain = []; plain[0] = 7;\n\
             print(plain[0], plain.length);"
        ),
        "7 false\n7 1\n"
    );
}

// ---------------------------------------------------------------------------
// Resizable ArrayBuffer
// ---------------------------------------------------------------------------

/// Run `source` and answer what it prints, with `.` failures reported through the message.
fn resizable(source: &str) -> String {
    let runtime = quickjs::Runtime::new();
    let mut context = quickjs::Context::new(&runtime);
    match context.eval(source) {
        Ok(_) => context.take_output(),
        Err(error) => panic!("{source} failed: {error}"),
    }
}

#[test]
fn a_fixed_buffer_reports_its_own_length_as_the_maximum() {
    // `maxByteLength` on a fixed buffer is its length, not `undefined`: every caller that
    // reads it does so before asking whether the buffer is resizable at all.
    assert_eq!(
        resizable(
            "let b = new ArrayBuffer(4);\n\
             print(b.byteLength, b.maxByteLength, b.resizable);\n"
        ),
        "4 4 false\n"
    );
}

#[test]
fn a_resizable_buffer_remembers_its_ceiling() {
    // The two numbers being equal does not make the buffers the same: this is the case that
    // a comparison-based implementation gets wrong.
    assert_eq!(
        resizable(
            "let b = new ArrayBuffer(4, {maxByteLength: 4});\n\
             print(b.byteLength, b.maxByteLength, b.resizable);\n\
             let c = new ArrayBuffer(4, {maxByteLength: 8});\n\
             c.resize(8); print(c.byteLength, c.maxByteLength);\n\
             c.resize(2); print(c.byteLength);\n"
        ),
        "4 4 true\n8 8\n2\n"
    );
}

#[test]
fn resizing_past_the_ceiling_throws_and_growing_zero_fills() {
    assert_eq!(
        resizable(
            "let b = new ArrayBuffer(2, {maxByteLength: 8});\n\
             new Uint8Array(b)[0] = 7;\n\
             b.resize(8);\n\
             let v = new Uint8Array(b);\n\
             print(v[0], v[7], v.buffer === b);\n\
             try { b.resize(9); } catch (e) { print(e.name); }\n\
             try { new ArrayBuffer(2).resize(4); } catch (e) { print(e.name); }\n\
             new Uint8Array(b).fill(1);\n\
             try { new ArrayBuffer(4, {maxByteLength: 2}); } catch (e) { print(e.name); }\n"
        ),
        "7 0 true\nRangeError\nTypeError\nRangeError\n"
    );
}

// ---------------------------------------------------------------------------
// The surface batch of §4.42 — every expectation below came from
// `oracle/quickjs-master/qjs -e …` unless it says otherwise.
// ---------------------------------------------------------------------------

#[test]
fn the_transcendental_family_is_present_and_exact_where_it_can_be() {
    // All eight were missing outright: `Math.acosh(1)` was
    // `TypeError: undefined is not a function`.
    //
    // **This test was wrong once, and the way it was wrong is the reason it reads like
    // this.** It first asserted `acos`…`log1p` to the last bit against the reference's
    // output measured on macOS, and CI failed on ubuntu-latest with
    // `Math.acosh(2)` = `1.3169578969248168` there against `…66` here. §21.3.2 calls these
    // functions *implementation-approximated*: a ULP either way is conforming, and pinning
    // one ties the suite to a single libm — which is exactly what this repo's own note on
    // §4.42 warns about, written in the same commit that broke it.
    //
    // So: the values that are exact on every libm are asserted exactly (the fixed points
    // and the infinities), and the rest are asserted to within a relative error small
    // enough to catch a wrong formula and large enough to tolerate the last bit.
    assert_eq!(
        value(
            "[Math.acosh(1), Math.asinh(0), Math.atanh(0), Math.cosh(0), Math.sinh(0), \
              Math.tanh(0), Math.expm1(0), Math.log1p(0)].join()"
        ),
        "0,0,0,1,0,0,0,0"
    );
    // 4 ULP at these magnitudes is ~1e-15; a wrong implementation (radians vs degrees, a
    // missing `sqrt`, `tan` where `tanh` belongs) is off by far more than that.
    assert_eq!(
        value(
            "let cases = [[Math.cosh, 1, 1.5430806348152437],                           [Math.sinh, 1, 1.1752011936438014],                           [Math.acosh, 2, 1.3169578969248166],                           [Math.asinh, 1, 0.881373587019543], \
                          [Math.tanh, 2, 0.9640275800758169], \
                          [Math.atanh, 0.5, 0.5493061443340549]]; \
             cases.every(function (c) { \
               let got = c[0](c[1]); \
               return Math.abs(got - c[2]) <= Math.abs(c[2]) * 1e-15; \
             })"
        ),
        "true"
    );
    // `log1p`/`expm1` exist for small arguments: `log(1 + 1e-10)` rounds its argument to 1
    // and answers exactly 0, so the *distinction* is what is asserted, not the digits.
    assert_eq!(
        value(
            "[Math.log1p(1e-10) > 0, Math.abs(Math.log1p(1e-10) - 1e-10) < 1e-20, \
              Math.expm1(1e-10) > 0].join()"
        ),
        "true,true,true"
    );
    // The edges are libm's, and they are the ones test262 checks.
    assert_eq!(
        value("[Math.acosh(0.5), Math.atanh(1), Math.atanh(-1), Math.sinh(-Infinity)].join()"),
        "NaN,Infinity,-Infinity,-Infinity"
    );
    // Signatures: `length` 1, not 0 — §21.3.2 gives every one-argument Math function 1.
    assert_eq!(
        value("[Math.acosh.length, Math.tanh.name].join()"),
        "1,tanh"
    );
}

#[test]
#[cfg_attr(
    not(feature = "intl"),
    ignore = "without `intl` there is no CLDR case data, so the mapping is unconditional"
)]
fn to_locale_case_mapping_is_locale_sensitive() {
    // §22.1.3.26 sends `toLocaleLowerCase` through `DefaultCaseConversion`, which reads
    // `SpecialCasing.txt`'s **conditional** mappings keyed by language: `"tr"` gives dotless
    // `ı` (U+0131) for `I` and `İ` (U+0130) for `i`. This test used to assert the opposite,
    // citing §22.1.3.24 — which is `toLowerCase`'s rule. `special_casing_Turkish.js` caught it.
    assert_eq!(
        value(r#""I".toLocaleLowerCase("tr") + "i".toLocaleUpperCase("tr")"#),
        "\u{131}\u{130}"
    );
    // The locale-free spelling still gets the unconditional mapping.
    assert_eq!(
        value(r#""I".toLocaleLowerCase() + "i".toLocaleUpperCase()"#),
        "iI"
    );
    // The full SpecialCasing conditional: Greek capital sigma at the end of a word.
    assert_eq!(value(r#""ΑΣ".toLocaleLowerCase()"#), "ας");
    assert_eq!(value(r#""ΑΣ Α".toLocaleUpperCase()"#), "ΑΣ Α");
    // A non-string receiver is coerced through `ToString`, not `RequireObjectCoercible`ed
    // into a TypeError: `Object(true).toLocaleLowerCase` is `"true"`.
    assert_eq!(
        value(
            "String.prototype.toLocaleLowerCase.call(true) + \
             String.prototype.toLocaleLowerCase.call(12)"
        ),
        "true12"
    );
    // Primitives, not just strings: the receiver goes through `ToString`, so `null` and
    // `undefined` are the only rejections.
    assert_eq!(
        value("String.prototype.toLocaleUpperCase.call(null === null ? 'x' : '')"),
        "X"
    );
    assert!(throws("String.prototype.toLocaleLowerCase.call(null)").starts_with("TypeError"));
    assert_eq!(
        value(
            "[String.prototype.toLocaleLowerCase.length, String.prototype.toLocaleUpperCase.length].join()"
        ),
        "0,0"
    );
}

#[test]
fn string_prototype_has_its_own_length_zero() {
    // Without it, `String.prototype.length` fell through the boxed-string getter and
    // answered `undefined`. Configurable is the one attribute that is true here.
    assert_eq!(
        value(
            "let d = Object.getOwnPropertyDescriptor(String.prototype, 'length');\n\
             [d.value, d.writable, d.enumerable, d.configurable].join()"
        ),
        "0,false,false,true"
    );
}

#[test]
fn annex_b_html_methods_escape_only_the_attribute_quote() {
    // The escaping is one-sided: `"` becomes `&quot;` in the attribute *value* and nothing
    // else is touched, so `<` in the value survives.
    assert_eq!(value(r#""x".anchor('a"b')"#), r#"<a name="a&quot;b">x</a>"#);
    assert_eq!(
        value(r#""x".fontcolor("re<d")"#),
        r#"<font color="re<d">x</font>"#
    );
    assert_eq!(
        value(
            r#"["x".bold(), "x".fixed(), "x".italics(), "x".small(), "x".strike(),
               "x".big(), "x".blink(), "x".sub(), "x".sup(), "x".fontsize(3)].join("")"#
        ),
        "<b>x</b><tt>x</tt><i>x</i><small>x</small><strike>x</strike><big>x</big>\
         <blink>x</blink><sub>x</sub><sup>x</sup><font size=\"3\">x</font>"
    );
    // A deliberate deviation: an absent value omits the attribute (§B.2.3.2 step 3) and
    // the reference throws "null or undefined are forbidden". test262 has no case for
    // this family at all, which is why it is recorded rather than chased.
    assert_eq!(value(r#""x".link() + "x".anchor()"#), "<a>x</a><a>x</a>");
    // `trimLeft`/`trimRight` are the *same function objects* as `trimStart`/`trimEnd`
    // (§22.1.3.31: "the same function object as"), not second copies — a detail
    // `define_method` would have got wrong by default, since it builds one per name.
    assert_eq!(
        value(
            "[String.prototype.trimLeft === String.prototype.trimStart, String.prototype.trimRight === String.prototype.trimEnd, '  x '.trimLeft(), '  x '.trimRight()].join('|')"
        ),
        "true|true|x |  x"
    );
}

#[test]
fn map_upsert_orders_the_lookup_the_call_and_the_write() {
    assert_eq!(
        value(
            "let m = new Map();\n\
             let a = m.getOrInsert('k', 1);\n\
             let b = m.getOrInsert('k', 2);\n\
             [a, b, m.get('k'), m.size].join()"
        ),
        "1,1,1,1"
    );
    // The callback receives the *canonical* key and only runs when the key is absent.
    assert_eq!(
        value(
            "let calls = [];\n\
             let m = new Map();\n\
             m.getOrInsertComputed('a', (k) => { calls.push(k); return 1; });\n\
             m.getOrInsertComputed('a', () => { throw new Error('not called'); });\n\
             calls.join()"
        ),
        "a"
    );
    // A callback that inserts the key itself has its value overwritten in place rather
    // than the key being appended twice (§24.1.3.x step 7 re-scans).
    assert_eq!(
        value(
            "let m = new Map();\n\
             m.getOrInsertComputed('k', (k) => { m.set(k, 'from-callback'); return 'final'; });\n\
             [m.size, m.get('k')].join()"
        ),
        "1,final"
    );
    // `IsCallable` is checked before the lookup, so a non-callable throws even for a
    // key that is present.
    assert!(
        throws("let m = new Map([[1, 2]]); m.getOrInsertComputed(1, 3)")
            .starts_with("TypeError: not a function")
    );
    // The internal-slot check has to reject a `Set`: the two collections share one
    // representation here, and these two cases used to pass *vacuously* because
    // `undefined` also throws.
    assert!(
        throws("Map.prototype.getOrInsert.call(new Set(), 1, 2)")
            .starts_with("TypeError: method called on a non-map")
    );
    assert!(
        throws("Map.prototype.getOrInsertComputed.call(new Set(), 1, (k) => k)")
            .starts_with("TypeError: method called on a non-map")
    );
}

#[test]
fn collection_keys_normalize_negative_zero_on_the_way_in() {
    // `SameValueZero` already made the two lookups agree, so only *storage* was wrong:
    // iteration handed back `-0`, observable through `Object.is`.
    assert_eq!(
        value(
            "let s = new Set([-0, 0]);\n\
             let m = new Map([[-0, 'v']]);\n\
             [s.size, Object.is([...s][0], -0), Object.is([...s][0], 0), \
              Object.is([...m.keys()][0], -0), m.get(0)].join()"
        ),
        "1,false,true,false,v"
    );
}

#[test]
fn error_constructors_inherit_from_error_and_is_error_sees_the_internal_slot() {
    assert_eq!(
        value(
            "[Object.getPrototypeOf(TypeError) === Error, \
              Object.getPrototypeOf(AggregateError) === Error, \
              Object.getPrototypeOf(SuppressedError) === Error].join()"
        ),
        "true,true,true"
    );
    // `[[ErrorData]]`, and not "looks like an error": a forged prototype, a forged
    // `Symbol.toStringTag`, and the constructors themselves are all false.
    assert_eq!(
        value(
            "[Error.isError(new Error()), Error.isError(new TypeError()), \
              Error.isError(new AggregateError([])), Error.isError(new SuppressedError()), \
              Error.isError(Error), Error.isError(TypeError), Error.isError({}), \
              Error.isError(Object.create(Error.prototype)), Error.isError('e')].join()"
        ),
        "true,true,true,true,false,false,false,false,false"
    );
    // A subclass that never calls `super()` still inherits `[[ErrorData]]` when the
    // constructor does reach `Error`; nothing here walks the prototype chain.
    assert_eq!(
        value("class E extends RangeError {}; Error.isError(new E())"),
        "true"
    );
}

#[test]
fn number_parse_int_and_parse_float_are_the_global_function_objects() {
    // §21.1.2.13: the *same* function object, not an equivalent one.
    assert_eq!(
        value(
            "[Number.parseInt === parseInt, Number.parseFloat === parseFloat, \
              Number.parseInt('0x1f'), Number.parseFloat('1.5x')].join()"
        ),
        "true,true,31,1.5"
    );
    assert!(throws("new Number.parseInt()").starts_with("TypeError"));
}

// ---------------------------------------------------------------------------
// `uint8array-base64` (§4.43). Every expectation came from
// `oracle/quickjs-master/qjs -e …`.
// ---------------------------------------------------------------------------

#[test]
fn base64_round_trips_the_rfc4648_vectors() {
    // The RFC's own vectors, which is what `fromBase64/results.js` uses.
    assert_eq!(
        value(
            "[Uint8Array.fromBase64('').length, Uint8Array.fromBase64('Zg==').join(), \
              Uint8Array.fromBase64('Zm8=').join(), Uint8Array.fromBase64('Zm9v').join(), \
              Uint8Array.fromBase64('Zm9vYmFy').join()].join('|')"
        ),
        "0|102|102,111|102,111,111|102,111,111,98,97,114"
    );
    // Encoding is the inverse, and `Zm8=`/`Zg==` are what the trailing-quantum rules
    // produce: two characters plus one `=`, one character plus `==`.
    assert_eq!(
        value(
            "[[102].length, new Uint8Array([102,111,111,98,97,114]).toBase64(), \
              new Uint8Array([102,111]).toBase64(), new Uint8Array([102]).toBase64()].join('|')"
        ),
        "1|Zm9vYmFy|Zm8=|Zg=="
    );
    // `omitPadding` strips the `=` and nothing else.
    assert_eq!(
        value(
            "[new Uint8Array([102]).toBase64({omitPadding: true}), \
              new Uint8Array([102,111]).toBase64({omitPadding: true})].join('|')"
        ),
        "Zg|Zm8"
    );
    // The result is a plain `Uint8Array` with the intrinsic prototype — not a species
    // result and not a subclass.
    assert_eq!(
        value(
            "let a = Uint8Array.fromBase64('Zm9v');   \
             [Object.getPrototypeOf(a) === Uint8Array.prototype, a.length, a.buffer.byteLength].join()"
        ),
        "true,3,3"
    );
}

#[test]
fn base64_alphabet_is_strict_in_both_directions() {
    // `-`/`_` are base64url only, and `+`/`/` are base64 only. Mixing them is a
    // `SyntaxError`, not a lenient accept.
    assert_eq!(
        value("Uint8Array.fromBase64('x-_y', {alphabet: 'base64url'}).join()"),
        "199,239,242"
    );
    assert_eq!(value("Uint8Array.fromBase64('x+/y').join()"), "199,239,242");
    assert!(
        throws("Uint8Array.fromBase64('x+/y', {alphabet: 'base64url'})").starts_with("SyntaxError")
    );
    assert!(throws("Uint8Array.fromBase64('x-_y')").starts_with("SyntaxError"));
    // Only ASCII whitespace is skipped, vertical tab is not — and `illegal-characters.js`
    // has a case for exactly that.
    assert_eq!(
        value("Uint8Array.fromBase64(' Z m 9 v ').join()"),
        "102,111,111"
    );
    assert!(throws(r"Uint8Array.fromBase64('Z\vm9v')").starts_with("SyntaxError"));
}

#[test]
fn last_chunk_handling_distinguishes_three_modes() {
    // `loose` (the default) decodes an unpadded quantum; `stop-before-partial` refuses to
    // decode it and says so; `strict` makes it an error.
    assert_eq!(
        value(
            "[Uint8Array.fromBase64('ZXhhZg').join(), \
              Uint8Array.fromBase64('ZXhhZg', {lastChunkHandling: 'stop-before-partial'}).join()].join('|')"
        ),
        "101,120,97,102|101,120,97"
    );
    assert!(
        throws("Uint8Array.fromBase64('ZXhhZg', {lastChunkHandling: 'strict'})")
            .starts_with("SyntaxError")
    );
    // Non-zero padding *bits*: `Zh==` decodes to the same byte as `Zg==` when lenient, but
    // `strict` looks at the discarded bits and refuses.
    assert_eq!(
        value("Uint8Array.fromBase64('ZXhhZh==').join()"),
        "101,120,97,102"
    );
    assert!(
        throws("Uint8Array.fromBase64('ZXhhZh==', {lastChunkHandling: 'strict'})")
            .starts_with("SyntaxError")
    );
    // `option-coercion.js`: the option must be a *primitive* string, and a `toString` on a
    // boxed one is never reached.
    assert!(
        throws("Uint8Array.fromBase64('Zg==', {alphabet: Object('base64')})")
            .starts_with("TypeError")
    );
    assert_eq!(
        value(
            "let calls = 0;   \
             try { Uint8Array.fromBase64('Zg==', {alphabet: {toString() { calls += 1; return 'base64'; }}}); } catch (e) {} \
             calls"
        ),
        "0"
    );
}

#[test]
fn hex_round_trips_and_rejects_odd_length_up_front() {
    assert_eq!(value("Uint8Array.fromHex('666f6f').join()"), "102,111,111");
    assert_eq!(value("new Uint8Array([255,0]).toHex()"), "ff00");
    // Odd length is refused *before* anything is written, unlike an illegal character in
    // the middle (`throws-when-string-length-is-odd.js` checks the target is untouched).
    assert!(throws("Uint8Array.fromHex('666')").starts_with("SyntaxError"));
    assert_eq!(
        value(
            "let t = new Uint8Array([9,9,9]);   \
             try { t.setFromHex('66f'); } catch (e) {} t.join()"
        ),
        "9,9,9"
    );
}

#[test]
fn set_from_reports_read_and_written_and_leaves_partial_output() {
    // The target is smaller than the input, so the decoder stops mid-quantum: `read` is 4
    // (one full quantum) and `written` is 3.
    assert_eq!(
        value(
            "let t = new Uint8Array(5); t.fill(255);   \
             let r = t.setFromBase64('Zm9vYmFy');     \
             [r.read, r.written, t.join()].join('|')"
        ),
        "4|3|102,111,111,255,255"
    );
    assert_eq!(
        value(
            "let t = new Uint8Array(2);   \
             let r = t.setFromHex('666f6f');   \
             [r.read, r.written, t.join()].join('|')"
        ),
        "4|2|102,111"
    );
    // An illegal character halfway leaves the chunks decoded before it in place — the
    // point of `writes-up-to-error.js`.
    assert_eq!(
        value(
            "let t = new Uint8Array(5); t.fill(255);   \
             try { t.setFromBase64('MjYyZm.9v'); } catch (e) { } \
             t.join()"
        ),
        "50,54,50,255,255"
    );
    // A zero-length target consumes nothing rather than erroring.
    assert_eq!(
        value(
            "let t = new Uint8Array(0);   \
             let r = t.setFromBase64('Zm9v');   \
             [r.read, r.written].join()"
        ),
        "0,0"
    );
}

#[test]
fn base64_methods_are_uint8array_only_and_read_options_before_detaching() {
    // The proposal puts all six on `Uint8Array` alone — not on the shared `%TypedArray%`.
    assert_eq!(
        value(
            "[typeof Uint16Array.fromHex, typeof Uint16Array.prototype.toBase64, \
              typeof Uint8Array.fromHex].join()"
        ),
        "undefined,undefined,function"
    );
    // A receiver of the wrong type is a `TypeError`, and so is a plain array.
    assert!(throws("Uint8Array.prototype.toHex.call(new Uint16Array(1))").starts_with("TypeError"));
    assert!(throws("Uint8Array.prototype.toBase64.call([])").starts_with("TypeError"));
    // The options are read *before* the detached check, so a getter that detaches wins and
    // the getter still runs once (`toBase64/detached-buffer.js`).
    assert_eq!(
        value(
            "let a = new Uint8Array(2); let calls = 0; let o = {};   \
             Object.defineProperty(o, 'alphabet', {get() { calls += 1; a.buffer.transfer(); return 'base64'; }}); \
             let threw = false;   \
             try { a.toBase64(o); } catch (e) { threw = e instanceof TypeError; }   \
             [threw, calls].join()"
        ),
        "true,1"
    );
    // Method descriptors: non-enumerable, writable, configurable (§`descriptor.js`).
    assert_eq!(
        value(
            "let d = Object.getOwnPropertyDescriptor(Uint8Array.prototype, 'toBase64');   \
             let f = Object.getOwnPropertyDescriptor(Uint8Array, 'fromHex');   \
             [d.enumerable, d.writable, d.configurable, f.enumerable, \
              d.value.length, f.value.length, d.value.name, f.value.name].join('|')"
        ),
        "false|true|true|false|0|1|toBase64|fromHex"
    );
}

// ---------------------------------------------------------------------------
// `json-parse-with-source` (§4.44). Expectations from the reference unless noted.
// ---------------------------------------------------------------------------

#[test]
fn raw_json_emits_its_text_verbatim() {
    // The point of the proposal: a number a double cannot hold survives a round trip.
    assert_eq!(
        value("JSON.stringify(JSON.rawJSON(9007199254740993n))"),
        "9007199254740993"
    );
    assert_eq!(
        value("JSON.stringify({a: JSON.rawJSON(1), b: [JSON.rawJSON('2')]})"),
        r#"{"a":1,"b":[2]}"#
    );
    // `toJSON` wins over `[[IsRawJSON]]`, and so does the replacer: both run first.
    assert_eq!(
        value("JSON.stringify({toJSON() { return JSON.rawJSON(3); }})"),
        "3"
    );
    assert_eq!(
        value("JSON.stringify({a: 1}, (k, v) => (k === 'a' ? JSON.rawJSON(9) : v))"),
        r#"{"a":9}"#
    );
    // The object is a null-prototype box whose only own property is `rawJSON`.
    assert_eq!(
        value(
            "let r = JSON.rawJSON(1);   \
             [Object.getPrototypeOf(r) === null, Object.getOwnPropertyNames(r).join(), \
              Object.getOwnPropertySymbols(r).length, JSON.isRawJSON(r)].join('|')"
        ),
        "true|rawJSON|0|true"
    );
    // Forging it is impossible: `[[IsRawJSON]]` is a slot, not a property.
    assert_eq!(
        value(
            "[JSON.isRawJSON({rawJSON: '123'}), JSON.isRawJSON({}), JSON.isRawJSON(1), \
              JSON.isRawJSON(undefined)].join()"
        ),
        "false,false,false,false"
    );
}

#[test]
fn raw_json_accepts_one_primitive_and_nothing_else() {
    // A symbol fails in `ToString` (a `TypeError`), everything else unparsable fails as a
    // `SyntaxError`. The two are distinguished by the suite, so the order matters.
    assert!(throws("JSON.rawJSON(Symbol('1'))").starts_with("TypeError"));
    for source in [
        r#"JSON.rawJSON(undefined)"#,
        r#"JSON.rawJSON({})"#,
        r#"JSON.rawJSON([])"#,
        r#"JSON.rawJSON('')"#,
        // Exactly one *primitive* node: a container is rejected even though it is valid JSON.
        r#"JSON.rawJSON('[1]')"#,
        r#"JSON.rawJSON('{}')"#,
        // Two nodes, and surrounding whitespace, are both rejected.
        r#"JSON.rawJSON('1 2')"#,
        r#"JSON.rawJSON(' 1')"#,
        r#"JSON.rawJSON('1 ')"#,
        // The extension dialect does not apply here.
        r#"JSON.rawJSON(NaN)"#,
        r#"JSON.rawJSON(Infinity)"#,
        // Malformed in ways only a parser notices.
        r#"JSON.rawJSON('1e')"#,
        r#"JSON.rawJSON('01')"#,
        r#"JSON.rawJSON('"\\u12"')"#,
        r#"JSON.rawJSON('tru')"#,
    ] {
        assert!(throws(source).starts_with("SyntaxError"), "{source}");
    }
    // The accepted ones, including a string literal that is itself JSON.
    assert_eq!(
        value(
            "[JSON.rawJSON('true').rawJSON, JSON.rawJSON('null').rawJSON, \
              JSON.rawJSON('\"x\"').rawJSON, JSON.rawJSON(-1.1e-1).rawJSON].join('|')"
        ),
        "true|null|\"x\"|-0.11"
    );
}

#[test]
fn the_reviver_sees_the_source_text_of_primitive_values_only() {
    // `1.0` parses to `1` but its source is `"1.0"` — that difference is the whole feature.
    assert_eq!(
        value(
            "let seen = [];   \
             JSON.parse('{\"a\": 1.0, \"b\": [2, {}], \"c\": {}}', function (k, v, ctx) {   \
               seen.push(k + '=' + (Object.prototype.hasOwnProperty.call(ctx, 'source') \
                 ? JSON.stringify(ctx.source) : '<none>'));   \
               return v;   \
             });   \
             seen.join('|')"
        ),
        "a=\"1.0\"|0=\"2\"|1=<none>|b=<none>|c=<none>|=<none>"
    );
    // A primitive root gets its source too, through the spec's `{\"\": value}` holder.
    assert_eq!(
        value(
            "let source;   \
             JSON.parse('1.0', function (k, v, ctx) { if (k === '') source = ctx.source; return v; });   \
             source"
        ),
        "1.0"
    );
    // The context is a fresh plain object per call, and its `source` is an ordinary data
    // property with all three attributes true.
    assert_eq!(
        value(
            "let contexts = [];   \
             JSON.parse('[1]', function (k, v, ctx) { contexts.push(ctx); return v; });   \
             let d = Object.getOwnPropertyDescriptor(contexts[0], 'source');   \
             [Object.getPrototypeOf(contexts[0]) === Object.prototype, \
              Object.getOwnPropertyNames(contexts[0]).join(), \
              d.writable, d.enumerable, d.configurable].join('|')"
        ),
        "true|source|true|true|true"
    );
}

#[test]
fn a_reviver_does_not_change_what_parse_returns_and_json_parse_coerces_its_text() {
    // Recording source text must not add anything observable to the parsed tree: the two
    // original tests that caught it compared own string *and symbol* keys.
    assert_eq!(
        value(
            "let o = JSON.parse('{\"a\": 1}', function (k, v) { return v; });   \
             [Object.getOwnPropertyNames(o).join(), Object.getOwnPropertySymbols(o).length].join('|')"
        ),
        "a|0"
    );
    // `ToString(text)` goes through `ToPrimitive`, so an object is parsed from what its
    // `toString` answers; the total convertor answered `[object Object]` and made every
    // such call a `SyntaxError`.
    assert_eq!(
        value(r#"JSON.parse({ toString() { return '"s"'; } })"#),
        "s"
    );
    assert!(throws(r#"JSON.parse(Symbol('x'))"#).starts_with("TypeError"));
    // `[null, 3.14].join()` is `",3.14"`, so the coercion assertions are spelled out.
    assert_eq!(
        value("[String(JSON.parse(null)), JSON.parse(3.14)].join('|')"),
        "null|3.14"
    );
    // The strict grammar rejects numbers `f64::from_str` would happily take. This was a
    // live hole: the scan is a character-class run, so `01` and `1.` both parsed to `1`.
    for source in ["JSON.parse('01')", "JSON.parse('1.')", "JSON.parse('-01')"] {
        assert!(throws(source).starts_with("SyntaxError"), "{source}");
    }
}

#[test]
fn a_direct_eval_reads_the_callers_own_arguments_object() {
    // The eval synthesised a fresh array here, so `eval("arguments") === arguments` was
    // false, the class was `[object Array]` rather than `[object Arguments]`, and a store
    // through it landed on the copy — `staging/sm/Function/strict-arguments.js` asks all
    // three. What the eval must see is the calling environment's `arguments` binding.
    assert_eq!(
        eval("function f(a){ return eval('arguments') === arguments } print(f(1))"),
        "true\n"
    );
    assert_eq!(
        eval(
            "function f(a){ return Object.prototype.toString.call(eval('arguments')) } \
             print(f(1))"
        ),
        "[object Arguments]\n"
    );
    // …and a store through the eval reaches the caller's object, in strict mode too —
    // where `arguments` is unmapped and the store still has to be visible afterwards.
    assert_eq!(
        eval(
            "function f(a){ 'use strict'; return eval('arguments[0] = 17; arguments[0]') } \
              print(f(42))"
        ),
        "17\n"
    );
    // No such binding, so the name is genuinely out of scope rather than an empty array.
    assert_eq!(
        eval("try { eval('arguments') } catch (e) { print(e.constructor.name) }"),
        "ReferenceError\n"
    );
}

#[test]
fn a_bound_function_prints_a_native_function_syntax_string() {
    // `name` is `"bound " + target.name` for a bound function, and echoing it verbatim
    // produced `function bound unbound() { … }` — two identifiers, which no
    // `NativeFunction` production allows. The identifier is optional, so it is omitted.
    assert_eq!(
        eval("print(String(function unbound(){}.bind(null)))"),
        "function () {\n    [native code]\n}\n"
    );
    // A plain builtin keeps its name: the omission is specific to bound functions.
    assert_eq!(
        eval("print(String(Math.max).slice(0, 13))"),
        "function max(\n"
    );
}

#[test]
fn apply_runs_to_primitive_on_an_object_length() {
    // `Value::to_number` answers `NaN` for an object instead of running `ToPrimitive`, so
    // an array-like whose `length` is an object called the target with no arguments at
    // all and never ran `valueOf` (`staging/sm/Function/15.3.4.3-01.js` step 5).
    assert_eq!(
        eval(
            "var called = false; \
             var arg = { length: { valueOf: function () { called = true; return 3 } } }; \
             function f(){ return arguments.length } \
             print(f.apply(null, arg), called)"
        ),
        "3 true\n"
    );
}

#[test]
fn the_function_constructor_parses_before_it_reads_new_target_prototype() {
    // §20.2.1.1 parses the parameter and body text first and reads the prototype at step
    // 7, so a throwing `prototype` getter on `new.target` must not run when the source is
    // a syntax error (`staging/sm/Function/create-function-parse-before-getprototype`).
    assert_eq!(
        eval(
            "var touched = false; \
             var target = Object.defineProperty(function(){}.bind(), 'prototype', { \
                 get: function () { touched = true; return null } }); \
             try { Reflect.construct(Function, ['@error'], target) } \
             catch (e) { print(e.constructor.name, touched) }"
        ),
        "SyntaxError false\n"
    );
}

#[test]
fn super_is_a_valid_destructuring_and_for_of_target() {
    // `[super.x] = it` and `for (super.x of it)` store through `put_super_value`: the base
    // is the home object's prototype but the receiver is `this`. The pattern-target path
    // only knew `put_field`/`put_array_el`, and `for (super.x of …)` reported
    // "this expression form is not supported by the compiler yet"
    // (`staging/sm/class/superPropDestructuring.js`, `superPropFor.js`).
    assert_eq!(
        eval(
            "class A { set x(v){ this.got = v } } \
              class B extends A { m(){ [super.x] = [5]; return this.got } } \
              print(new B().m())"
        ),
        "5\n"
    );
    assert_eq!(
        eval(
            "class A { set x(v){ this.got = v } } \
              class B extends A { m(){ for (super.x of [7]) {} return this.got } } \
              print(new B().m())"
        ),
        "7\n"
    );
    // A computed key keeps working, and a rest target takes the same route.
    assert_eq!(
        eval(
            "class A { set x(v){ this.got = v } } \
              class B extends A { m(){ let k = 'x'; [super[k]] = [9]; return this.got } } \
              print(new B().m())"
        ),
        "9\n"
    );
    // `rot4l`/`rot5l` were declared in the opcode table with no interpreter arm, so they
    // are checked directly rather than only through the one construct that emits them.
    assert_eq!(
        eval(
            "class A { get x(){ return 1 } set x(v){ this.got = v } } \
              class B extends A { m(){ [super.x, super.x] = [2, 3]; return this.got } } \
              print(new B().m())"
        ),
        "3\n"
    );
}

#[test]
fn regexp_source_escapes_what_a_literal_could_not_carry() {
    // §22.2.6.13's `EncodeCompileTimeString`: the answer has to re-parse as `/` + source +
    // `/`. Raw U+2028/U+2029 are `LineTerminator`s, so they must come back escaped — the
    // reference reports them verbatim, which is why `/` + source + `/` did not parse there
    // (`staging/sm/RegExp/source.js`, `toString.js`).
    assert_eq!(
        eval(r#"print(JSON.stringify(new RegExp("\u2028\u2029").source))"#),
        "\"\\\\u2028\\\\u2029\"\n"
    );
    // A `/` needs no escape inside a character class, and *does* need one outside it.
    assert_eq!(
        eval("print(/[/]/.source, /[\\\\/]/.source, /a\\/b/.source)"),
        "[/] [\\\\/] a\\/b\n"
    );
    // A backslash already in the pattern is the escape: `RegExp("\\\n")` is `\` + newline,
    // so the answer is `\n` rather than `\\n` (`staging/sm/RegExp/escape.js`).
    assert_eq!(
        eval(r#"print(JSON.stringify(new RegExp("\\\n").source))"#),
        "\"\\\\n\"\n"
    );
    // And the round trip is what the tests actually assert.
    assert_eq!(
        eval(r#"var s = new RegExp("\u2028").source; print(eval("/" + s + "/").source === s)"#),
        "true\n"
    );
}

#[test]
fn a_descriptor_is_walked_the_way_to_property_descriptor_says() {
    // §6.2.6.5 writes every clause as `If HasProperty(Obj, "value") …`. Both halves are
    // observable on a scriptable proxy, and the walk order is too — the earlier code ran
    // only the `Get`, and started at `get` rather than at `value`
    // (`staging/sm/object/defineProperty-proxy.js` counts the calls).
    assert_eq!(
        eval(
            "var log = []; \
              var p = new Proxy({enumerable:true,configurable:true,value:3,writable:true}, {\
                  has:function(t,id){ log.push('has ' + id); return id in t }, \
                  get:function(t,id){ log.push('get ' + id); return t[id] } }); \
              Object.defineProperty({}, 'x', p); \
              print(log.join(','))"
        ),
        "has enumerable,get enumerable,has configurable,get configurable,has value,get value,\
has writable,get writable,has get,has set\n"
    );
    // A descriptor names only its own halves, and `Object.getOwnPropertyNames(desc)` in the
    // trap sees them in the spec's order (`staging/sm/object/property-descriptor-order.js`).
    assert_eq!(
        eval(
            "var p = new Proxy({}, { defineProperty:function(t,k,d){ \
                  print(Object.getOwnPropertyNames(d).join(',')); return true } }); \
              Object.defineProperty(p, 'foo', {configurable:true, set:function(){}})"
        ),
        "set,configurable\n"
    );
    assert_eq!(
        eval(
            "var p = new Proxy({}, { defineProperty:function(t,k,d){ \
                  print(Object.getOwnPropertyNames(d).join(',')); return true } }); \
              Object.defineProperty(p, 'foo', {get:function(){}, enumerable:true})"
        ),
        "get,enumerable\n"
    );
    // …and the data half keeps the reference's `value, writable, enumerable, configurable`.
    assert_eq!(
        eval(
            "var p = new Proxy({}, { defineProperty:function(t,k,d){ \
                  print(Object.getOwnPropertyNames(d).join(',')); return true } }); \
              Object.defineProperty(p, 'foo', {value:1, writable:true, enumerable:true, \
                                               configurable:true})"
        ),
        "value,writable,enumerable,configurable\n"
    );
}

#[test]
fn a_property_after_a_computed_key_in_a_pattern_reads_from_the_right_source() {
    // `nested` is the case where the `dup` of the source is skipped because the read was
    // expected to keep its own copy — the literal-key arm did that with `get_field2`, and
    // the computed arm did not. So every *later* property of the pattern read from
    // `undefined` (`staging/sm/object/values-entries-lazy-props.js`).
    assert_eq!(
        eval("var k = 'a'; let {[k]: v, b} = {a:1, b:2}; print(v, b)"),
        "1 2\n"
    );
    assert_eq!(
        eval("var k = 'a'; let {[k]: v, b: b2} = {a:1, b:2}; print(v, b2)"),
        "1 2\n"
    );
    // …including through a `for-of` head, which is where the staging test reads it.
    assert_eq!(
        eval(
            "var k = 'a'; \
              for (let {[k]: v, b} of [{a:1, b:2}]) print(v, b)"
        ),
        "1 2\n"
    );
    // A shorthand before the computed key was already fine; keep it that way.
    assert_eq!(
        eval("var k = 'b'; let {a, [k]: v} = {a:1, b:2}; print(a, v)"),
        "1 2\n"
    );
}

#[test]
fn a_prototype_is_not_an_instance_of_its_own_constructor() {
    // §10.3.1 step 6 starts the walk at `O.[[GetPrototypeOf]]()`, not at `O`. Starting at
    // `O` made the one object that *is* `C.prototype` answer `true` for `instanceof C`,
    // which contradicts both the spec and the reference (`Date.prototype instanceof Date`
    // is the case `staging/sm/Date/prototype-is-not-a-date.js` pins).
    assert_eq!(
        eval(
            "function A(){} class B{} var d = new Date(); \
             print(A.prototype instanceof A, B.prototype instanceof B, \
                   Function.prototype instanceof Function, \
                   Date.prototype instanceof Date)"
        ),
        "false false false false\n"
    );
    // …and an ordinary instance is still an instance, so the fix is the starting point
    // and not the loop.
    assert_eq!(
        eval(
            "function A(){} var a = new A(); \
             print(a instanceof A, a instanceof Object, a instanceof Function, \
                   Object.getPrototypeOf(Date.prototype) === Object.prototype)"
        ),
        "true true false true\n"
    );
    // A subclass instance is an instance of both, which the chain walk still answers.
    assert_eq!(
        eval("class P{} class C extends P{} print(new C() instanceof C, new C() instanceof P)"),
        "true true\n"
    );
}

#[test]
fn for_in_converts_a_primitive_string_to_object() {
    // §14.7.5.6 step 5 is a `ToObject(exprValue)`; the index properties of a string live
    // on the wrapper, not in a table the raw primitive has, so without the conversion
    // `for (var k in "ab")` ran zero iterations (`staging/sm/statements/
    // for-inof-name-iteration-expression-contains-index-string`).
    assert_eq!(
        eval("var r = []; for (var k in 'ab') r.push(k); print(r.join());"),
        "0,1\n"
    );
    // Step 3 returns before the conversion for nullish, so those loops stay empty.
    assert_eq!(
        eval("var n = 0; for (var k in null) n++; for (var k in undefined) n++; print(n);"),
        "0\n"
    );
}

#[test]
fn returning_from_a_finally_closes_the_for_of_iterator() {
    // A `return` out of a `for-of` body whose `finally` runs has an `undefined` above the
    // `catch_offset` marker (the dummy value `gosub` is handed). Stopping the `nip_catch`
    // scan at the first `undefined` left the marker and the `iter next` pair on the stack,
    // so the `iterator_close` that followed closed the loop's `next` method instead of
    // its iterator and `return` was never called
    // (`staging/sm/statements/for-inof-finally`).
    assert_eq!(
        eval(
            "var closed = 0; \
             var it = { [Symbol.iterator]() { return { \
                 next() { return { value: 1, done: false }; }, \
                 return() { closed++; return {}; } \
             }; } }; \
             var f = function () { \
                 for (var x of it) { try {} finally { return 7; } } \
             }; \
             var r = f(); print(r, closed);"
        ),
        "7 1\n"
    );
}

#[test]
fn assigning_to_a_primitive_uses_the_primitive_as_receiver() {
    // §6.2.5.6 boxes the base but passes `GetThisValue(V)` — the primitive — as the
    // receiver. With the box as receiver, a writable data property on the prototype made
    // `OrdinarySetWithOwnDescriptor` create the property on the throwaway wrapper and
    // report success, so strict assignment did not throw
    // (`staging/sm/strict/primitive-assignment`).
    assert_eq!(
        value(
            "var r; try { (function(){ 'use strict'; (10).x = 1; })(); r = 'no'; } \
             catch (e) { r = e instanceof TypeError; } r"
        ),
        "true"
    );
    // Sloppy assignment still yields the value, and a setter sees the primitive `this`.
    assert_eq!(
        value(
            "var n = 0; \
             Object.defineProperty(Number.prototype, 'y', { set(v) { 'use strict'; n = typeof this + ':' + v; } }); \
             var r = (10).y = 3; r + '|' + n"
        ),
        "3|number:3"
    );
}
