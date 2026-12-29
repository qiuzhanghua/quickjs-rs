//! P5 S4: the four real bugs the test262 re-pin trial found (docs/s4-test262-repin-trial.md).
//!
//! Each one was a promised builtin answering wrongly, and the `substr` one was a
//! script-triggerable panic (`'abc'.substr(1, Infinity)`). These tests pin the fixed
//! behaviour without needing the new test262 checkout.

use quickjs::{Context, Runtime};

fn run(source: &str) -> String {
    let rt = Runtime::new();
    let mut ctx = Context::new(&rt);
    match ctx.eval(source) {
        Ok(_) => ctx.output().to_string(),
        Err(error) => panic!(
            "{source:?} failed: {error}\noutput so far: {}",
            ctx.output()
        ),
    }
}

/// `String.prototype.substr` converts `length` with `ToIntegerOrInfinity` and clamps it to
/// `[0, size - start]`. Before the fix the raw value went through `to_number`, so a
/// throwing `valueOf` never ran, and `Infinity` saturated to `usize::MAX` and made
/// `start + count` wrap, which panicked on `&text[start..end]`.
#[test]
fn substr_length_uses_to_integer_or_infinity_and_never_panics() {
    let out = run(r#"
print(JSON.stringify("abc".substr(1, Infinity)));
print(JSON.stringify("abc".substr(1, -Infinity)));
print(JSON.stringify("abc".substr(1, 1.9)));
print(JSON.stringify("abc".substr(1, -0.5)));
print(JSON.stringify("abc".substr(1, NaN)));
print(JSON.stringify("abc".substr(-Infinity, 2)));
print(JSON.stringify("abc".substr(1, 0.5)));
print(JSON.stringify("abc".substr(1, 100)));
let called = 0;
try {
  "".substr(0, { valueOf() { called++; throw new Error("boom"); } });
  print("no throw");
} catch (e) {
  print(e.message, called);
}
print("abc".substr(0, { valueOf() { called++; return 2; } }), called);
try {
  "".substr(0, Symbol("s"));
  print("no throw");
} catch (e) {
  print(e.name);
}
"#);
    assert_eq!(
        out,
        "\"bc\"\n\
         \"\"\n\
         \"b\"\n\
         \"\"\n\
         \"\"\n\
         \"ab\"\n\
         \"\"\n\
         \"bc\"\n\
         boom 1\n\
         ab 2\n\
         TypeError\n"
    );
}

/// `Reflect.set` on a non-extensible array reports the refusal instead of claiming
/// success, and the refused write changes neither `length` nor the elements.
#[test]
fn reflect_set_on_a_non_extensible_array_reports_the_refusal() {
    let out = run(r#"
var factories = [
  ["empty", function() { return []; }],
  ["dense", function() { return [1, 2]; }],
  ["holey", function() { return [1, , 3]; }],
  ["new Array(2)", function() { return new Array(2); }]
];
var wrong = [];
factories.forEach(function(entry) {
  var length = entry[1]().length;
  [length, length + 4, 4294967294].forEach(function(index) {
    var array = Object.preventExtensions(entry[1]());
    if (Reflect.set(array, index, 0) !== false) wrong.push("set " + entry[0] + " " + index);
    if (array.length !== length) wrong.push("length " + entry[0] + " " + index);
    if (Object.prototype.hasOwnProperty.call(array, index)) wrong.push("own " + entry[0] + " " + index);
  });
});
print(wrong.length === 0 ? "all-refused" : wrong.join(","));
// A still-extensible array accepts the same write, and a sealed one refuses a hole.
var growing = [1, 2];
print(Reflect.set(growing, 4, 0), growing.length);
var sealed = Object.seal([1, , 3]);
print(Reflect.set(sealed, 1, 9), Object.prototype.hasOwnProperty.call(sealed, 1));
var noLength = [];
Object.defineProperty(noLength, "length", { writable: false });
print(Reflect.set(noLength, 0, 1), noLength.length);
"#);
    assert_eq!(out, "all-refused\ntrue 5\nfalse false\nfalse 0\n");
}

/// `Object.groupBy` and `Map.groupBy` close the iterator when the callback throws, and
/// `Object.groupBy` also when `ToPropertyKey` throws on its answer (`IfAbruptCloseIterator`
/// around the body of the group loop).
#[test]
fn group_by_closes_the_iterator_when_the_body_throws() {
    let out = run(r#"
function countingIterable() {
  var state = { returns: 0 };
  state.iterable = {};
  state.iterable[Symbol.iterator] = function() {
    return {
      next: function() { return { value: 1, done: false }; },
      return: function() { state.returns++; return {}; }
    };
  };
  return state;
}
var cases = [];
var s = countingIterable();
try { Map.groupBy(s.iterable, function() { throw new Error("cb"); }); } catch (e) { cases.push(e.message); }
cases.push(s.returns);
s = countingIterable();
try { Object.groupBy(s.iterable, function() { throw new Error("cb"); }); } catch (e) { cases.push(e.message); }
cases.push(s.returns);
s = countingIterable();
try { Object.groupBy(s.iterable, function() { return { toString: function() { throw new Error("key"); } }; }); } catch (e) { cases.push(e.message); }
cases.push(s.returns);
print(cases.join(","));
// A throwing `return` does not replace the error that was already propagating.
var original = {};
original[Symbol.iterator] = function() {
  return {
    next: function() { return { value: 1, done: false }; },
    return: function() { throw new Error("from-return"); }
  };
};
try { Map.groupBy(original, function() { throw new Error("from-callback"); }); }
catch (e) { print(e.message); }
"#);
    assert_eq!(out, "cb,1,cb,1,key,1\nfrom-callback\n");
}

/// `Iterator.prototype.drop` discards the first `limit` results with `IteratorStep`, which
/// does not read `value`. The old code went through the same step that reads it.
#[test]
fn iterator_drop_does_not_read_the_value_of_dropped_results() {
    let out = run(r#"
var valueGets = [];
class TestIterator extends Iterator {
  constructor(length) {
    super();
    this.count = 0;
    this.length = length;
  }
  next() {
    let n = ++this.count;
    if (n > this.length) return { done: true, value: undefined };
    return { done: false, get value() { valueGets.push(n); return n; } };
  }
}
let iterator = new TestIterator(3).drop(2);
print(JSON.stringify(valueGets));
let result = iterator.next();
print(result.value, result.done, JSON.stringify(valueGets));
valueGets = [];
iterator = new TestIterator(2).drop(3);
result = iterator.next();
print(result.value, result.done, JSON.stringify(valueGets));
"#);
    assert_eq!(out, "[]\n3 false [3]\nundefined true []\n");
}
