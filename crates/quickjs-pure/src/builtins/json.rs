//! `JSON`.
//!
//! `JSON.stringify` is specified in terms of a *serialisation state* that the
//! indentation threads through, and the output is compared byte for byte by the
//! reference test suite — including the trailing-newline-free format with `indent`
//! and the exact placement of `": "`. That is why the writer below is explicit about
//! separators rather than leaning on a generic pretty-printer.
//!
//! `JSON.parse` accepts the strict JSON grammar; the reference also accepts a few
//! extensions, but nothing here depends on them.

use crate::builtins::{arg, define_method, install_tag};
use crate::interp::{Interp, JsResult};
use crate::object::{JsObject, Property, PropertyKey};
use crate::value::{Value, number_to_string, try_wtf8_to_units};
use js_gc::Gc;

/// Install `JSON`.
pub fn install(interp: &mut Interp<'_>) {
    let object_proto = interp.realm.object_proto.clone();
    let json = interp.new_object(Some(object_proto));
    // §21.3: `Object.prototype.toString.call(JSON)` is `[object JSON]`.
    install_tag(&json, "JSON", interp);
    define_method(&json, "stringify", 3, stringify, interp);
    define_method(&json, "parse", 2, parse, interp);
    // The `json-parse-with-source` proposal's other half. Both were absent, and the pair was
    // filed in the test262 skip list under "engine does not have the feature" — which was
    // true of these two *methods* and false of the `context.source` argument to a reviver,
    // so the skip hid 21 cases that had two different causes (`docs/test262-status.md` §4.44).
    define_method(&json, "rawJSON", 1, raw_json, interp);
    define_method(&json, "isRawJSON", 1, is_raw_json, interp);
    let global = interp.realm.global.clone();
    global.define(
        "JSON",
        Property::with_attributes(Value::Object(json), true, false),
    );
}

// ---------------------------------------------------------------------------
// stringify
// ---------------------------------------------------------------------------

fn stringify(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let value = arg(args, 0);
    // The second argument restricts or rewrites what is serialised: a function is called for
    // every key, an array is the list of keys that survive. Ignoring it made
    // `JSON.stringify({a:1,b:2}, ["a"])` emit both keys.
    let replacer = Replacer::new(interp, &arg(args, 1))?;
    // §25.5.2 steps 5–9: the indent is a number of spaces or a string used verbatim, and a
    // **wrapper** is unwrapped first. Ignoring the wrapper arm meant
    // `JSON.stringify(x, null, new Number(2))` came out unindented
    // (`space-number-object`, `space-string-object`) and `new Number(1.5)` was not the two
    // spaces `ToIntegerOrInfinity` gives it (`space-number-float`).
    //
    // The wrapper is unwrapped with **`ToNumber` / `ToString`, not by reading its slot**:
    // `new Number(1)` whose `valueOf` answers `3` indents by three, and one whose `valueOf`
    // throws makes `JSON.stringify` throw (`space-number-object` asserts both).
    let space = arg(args, 2);
    let space = match &space {
        Value::Object(wrapper) => match interp.internal_get(wrapper, "_value") {
            Some(Value::String(_)) => {
                let text = interp.to_js_string(&space)?;
                match interp.box_alloc(interp.try_string(text))? {
                    Value::String(text) => Value::String(text),
                    _ => Value::Undefined,
                }
            }
            Some(Value::Int(_) | Value::Float(_)) => Value::Float(interp.to_js_number(&space)?),
            _ => Value::Undefined,
        },
        other => other.clone(),
    };
    let indent = match &space {
        Value::Int(_) | Value::Float(_) => {
            // `ToIntegerOrInfinity`, then `min(10, …)`.
            let count = interp.to_js_number(&space)?.trunc().clamp(0.0, 10.0) as usize;
            " ".repeat(count)
        }
        // The first ten **code units**, so an astral character counts as two.
        Value::String(text) => text
            .wtf8()
            .slice_units(0, 10)
            .to_string_lossy()
            .into_owned(),
        _ => String::new(),
    };
    let mut out = Buffer::new();
    let mut stack: Vec<Gc<JsObject>> = Vec::new();
    let root = make_root_holder(interp, &value)?;
    match write_value(
        interp,
        &mut Writer {
            out: &mut out,
            indent: &indent,
            depth: 0,
            stack: &mut stack,
        },
        &root,
        &value,
        "",
        &replacer,
    )? {
        // `undefined`, a function and a symbol serialise to nothing at the top level.
        true => interp.box_alloc(interp.try_string(out.into_string())),
        false => Ok(Value::Undefined),
    }
}

/// The `{"": value}` wrapper the spec puts around the root value.
///
/// A replacer function is called with this as `this` for the root, and `this[""]` is the
/// value — which is how a replacer that recurses through `this` gets its starting point.
fn make_root_holder(interp: &mut Interp<'_>, value: &Value) -> JsResult<Value> {
    // §25.5.1.1 step 6: `OrdinaryObjectCreate(%Object.prototype%)`, and the root goes on it
    // with `CreateDataProperty` — not `Set`. Two consequences, both tested: a
    // `Object.prototype[""]` setter must **not** run (`reviver-wrapper` plants one that
    // throws), and the holder inherits `Object.prototype` rather than having a null
    // prototype (`reviver-wrapper` checks `Object.getPrototypeOf(wrapper)`).
    let holder =
        interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;
    holder.define("", Property::with_attributes(value.clone(), true, true));
    Ok(Value::Object(holder))
}

/// `JSON.stringify`'s `replacer` argument.
///
/// A function is called with the holder and the key; an array names the properties to keep.
/// Anything else (including `undefined`) is the identity.
enum Replacer {
    None,
    /// The function to call, and the raw value to pass as `this` (the holder).
    Function(Value),
    /// The keys to keep, in the order first seen.
    Keys(Vec<String>),
}

impl Replacer {
    fn new(interp: &mut Interp<'_>, value: &Value) -> JsResult<Replacer> {
        let Value::Object(object) = value else {
            return Ok(Replacer::None);
        };
        if object.is_callable() {
            return Ok(Replacer::Function(value.clone()));
        }
        // §25.5.2 step 4.b.i is `IsArray`, which **throws** for a revoked proxy: its proxy
        // slots are checked before the target's own kind. `is_array()` alone answers
        // `false` for a revoked proxy, so it silently became "no replacer"
        // (`replacer-array-proxy-revoked`).
        if object.proxy_state().is_some() {
            interp.proxy_parts(object)?;
        }
        if !object.is_array() {
            return Ok(Replacer::None);
        }
        // §25.5.2 step 4.a: `LengthOfArrayLike(replacer)` — `Get(replacer, "length")` then
        // `ToLength`, both script-visible. `array_length()` answers `None` for a **proxy**,
        // which made `JSON.stringify(x, new Proxy(["b"], {}))` emit `{}`.
        let length = match interp.get_property(object, "length")? {
            None | Some(Value::Undefined) => 0,
            Some(value) => {
                let number = interp.to_js_number(&value)?;
                if number.is_nan() || number <= 0.0 {
                    0
                } else {
                    number.min(9_007_199_254_740_991.0) as usize
                }
            }
        };
        let mut keys: Vec<String> = Vec::new();
        for index in 0..length {
            let Some(element) = interp.get_property(object, &index.to_string())? else {
                continue;
            };
            // 4.a.iv: a String contributes itself; a Number or BigInt is `ToString`'d; a
            // String/Number/BigInt **wrapper** is `ToString`'d as well. The wrapper arm was
            // missing, so `JSON.stringify({a: 2}, [new String("a")])` emitted `{}`.
            let text = match &element {
                Value::String(text) => {
                    let bytes = text.try_wtf8().map_err(|_| interp.out_of_memory())?;
                    crate::value::try_wtf8_to_string_lossy(bytes)
                        .map_err(|_| interp.out_of_memory())?
                }
                Value::Int(_) | Value::Float(_) | Value::BigInt(_) => {
                    interp.to_js_string(&element)?
                }
                Value::Object(wrapper) => match interp.internal_get(wrapper, "_value") {
                    Some(Value::String(_) | Value::Int(_) | Value::Float(_) | Value::BigInt(_)) => {
                        interp.to_js_string(&element)?
                    }
                    _ => continue,
                },
                _ => continue,
            };
            if !keys.contains(&text) {
                interp.try_push(&mut keys, text)?;
            }
        }
        Ok(Replacer::Keys(keys))
    }

    /// The `PropertyList` an array replacer builds, in its own order.
    ///
    /// `SerializeJSONObject` walks this list rather than the object's own keys, which is
    /// the only way `JSON.stringify({a:1,b:2,c:3}, ["c","b","a"])` can answer
    /// `{"c":3,"b":2,"a":1}` — filtering the object's keys kept insertion order
    /// (`replacer-array-order`).
    fn property_list(&self) -> Option<&[String]> {
        match self {
            Replacer::Keys(keys) => Some(keys),
            _ => None,
        }
    }

    /// `SerializeJSONProperty`'s replacer step: the function replaces the value.
    fn apply(
        &self,
        interp: &mut Interp<'_>,
        holder: &Value,
        value: &Value,
        key: &str,
    ) -> JsResult<Value> {
        let Replacer::Function(function) = self else {
            return Ok(value.clone());
        };
        interp.call_value(
            function.clone(),
            holder.clone(),
            vec![interp.box_alloc(interp.try_string(key))?, value.clone()],
        )
    }
}

/// Serialise `value` into `out`. Returns whether anything was written, which is how
/// a top-level `undefined` becomes the value `undefined` rather than `"undefined"`.
///
/// `key` is the property name the value was read from, which `toJSON` receives; the
/// root value is passed the empty string, as the spec's wrapper object does.
/// The primitive inside a wrapper object, or the value unchanged.
///
/// `_value` is the slot this engine's `new Number(x)` and `Object(x)` fill in, so it is
/// the same thing the spec's internal slots carry.
fn unwrap_primitive_wrapper(interp: &mut Interp<'_>, value: &Value) -> JsResult<Value> {
    let Some(object) = value.as_object().cloned() else {
        return Ok(value.clone());
    };
    let Some(inner) = interp.internal_get(&object, "_value") else {
        return Ok(value.clone());
    };
    // §25.5.2.2 `SerializeJSONProperty` step 3: Number and String boxes go through
    // `ToNumber`/`ToString` (so script `valueOf`/`toString`/`@@toPrimitive` run), while
    // Boolean and BigInt boxes use the internal slot directly. An ordinary object that
    // happens to have `_value` keeps serialising as an object.
    match inner {
        Value::Bool(_) | Value::BigInt(_) => Ok(inner),
        Value::String(_) => {
            let text = interp.to_string_strict(&Value::Object(object))?;
            interp.box_alloc(interp.try_string(text))
        }
        Value::Int(_) | Value::Float(_) => {
            let number = interp.to_js_number(&Value::Object(object))?;
            Ok(Value::Float(number))
        }
        _ => Ok(value.clone()),
    }
}

/// The verbatim JSON text of a `[[IsRawJSON]]` object, if that is what `object` is.
fn raw_json_text(interp: &mut Interp<'_>, object: &Gc<JsObject>) -> JsResult<Option<String>> {
    let Some(marker) = interp.internal_get(object, "_is_raw_json") else {
        return Ok(None);
    };
    if !marker.to_boolean() {
        return Ok(None);
    }
    let Some(text) = object
        .own_property("rawJSON")
        .and_then(|property| property.value)
    else {
        return Ok(None);
    };
    match &text {
        Value::String(text) => {
            let bytes = text.try_wtf8().map_err(|_| interp.out_of_memory())?;
            crate::value::try_wtf8_to_string_lossy(bytes)
                .map(Some)
                .map_err(|_| interp.out_of_memory())
        }
        _ => Ok(Some(text.to_js_string())),
    }
}

/// Where the text is being written: the buffer, the indent unit and how deep the current
/// value sits. Grouped so `write_value` keeps a readable argument list.
struct Writer<'a> {
    out: &'a mut Buffer,
    indent: &'a str,
    depth: usize,
    /// `SerializeJSONProperty`'s `stack`: the objects currently being serialised, root
    /// first. Meeting one twice means the value graph has a cycle, and the spec makes that
    /// a `TypeError` rather than an attempt to describe the loop.
    ///
    /// Without this the recursion below ran off the *Rust* stack and aborted the whole
    /// process — no JS-level limit could stop it, because the recursion was in the host.
    stack: &'a mut Vec<Gc<JsObject>>,
}

/// A string buffer whose growth is reported instead of aborting. The writer below is
/// recursive and builds several intermediate texts (one per object property), so every
/// output-sized allocation is checked and turned into `InternalError`.
struct Buffer {
    text: String,
}

impl Buffer {
    fn new() -> Self {
        Self {
            text: String::new(),
        }
    }

    fn into_string(self) -> String {
        self.text
    }

    fn push_str(&mut self, text: &str, interp: &mut Interp<'_>) -> JsResult<()> {
        self.text
            .try_reserve(text.len())
            .map_err(|_| interp.out_of_memory())?;
        self.text.push_str(text);
        Ok(())
    }

    fn push(&mut self, character: char, interp: &mut Interp<'_>) -> JsResult<()> {
        let mut bytes = [0u8; 4];
        self.push_str(character.encode_utf8(&mut bytes), interp)
    }

    /// Write `\uXXXX` without a temporary `format!` string.
    fn push_escape_u16(&mut self, unit: u16, interp: &mut Interp<'_>) -> JsResult<()> {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let bytes = [
            b'\\',
            b'u',
            HEX[((unit >> 12) & 0xf) as usize],
            HEX[((unit >> 8) & 0xf) as usize],
            HEX[((unit >> 4) & 0xf) as usize],
            HEX[(unit & 0xf) as usize],
        ];
        let text = std::str::from_utf8(&bytes).expect("escape is ASCII");
        self.push_str(text, interp)
    }
}

fn write_value(
    interp: &mut Interp<'_>,
    writer: &mut Writer<'_>,
    holder: &Value,
    value: &Value,
    key: &str,
    replacer: &Replacer,
) -> JsResult<bool> {
    // `out` and `stack` are separate fields, so borrowing both at once is fine.
    let Writer {
        out,
        indent,
        depth,
        stack,
    } = writer;
    let (indent, depth) = (*indent, *depth);
    // The array form does **not** filter here: its `PropertyList` decides which keys
    // `SerializeJSONObject` walks at all (see `write_object`), while an *array* serialises
    // every position regardless. Filtering by key at this level made
    // `JSON.stringify([1, {}], [])` emit `[null,null]`.
    // A value carrying a `toJSON` method is replaced by whatever that returns, and
    // the replacement is not asked for `toJSON` again. This is how a `Date`
    // serialises to its ISO string.
    let value = &call_to_json(interp, value, key)?;
    // A replacer *function* receives the value after `toJSON` and may replace it outright.
    // `this` is the holder — the object or array the value was read from — because a
    // replacer commonly reads sibling properties through `this[key]`.
    let value = &replacer.apply(interp, holder, value, key)?;
    // A wrapper object serialises as the primitive it wraps: `JSON.stringify(Object(1))`
    // is `"1"`, not `"{}"`. SerialiseJSONProperty unwraps `[[NumberData]]`,
    // `[[StringData]]`, `[[BooleanData]]` and `[[BigIntData]]` before looking at the
    // object's enumerable keys, and a wrapper has none of its own — which is why skipping
    // the step printed an empty object.
    let value = &unwrap_primitive_wrapper(interp, value)?;
    // A value carrying `[[IsRawJSON]]` is emitted verbatim, after `toJSON` and the replacer
    // have had their say — `JSON.stringify({toJSON: () => JSON.rawJSON(3)})` is `"3"`, and
    // a replacer that returns a rawJSON object gets the same treatment.
    if let Value::Object(object) = value
        && let Some(text) = raw_json_text(interp, object)?
    {
        out.push_str(&text, interp)?;
        return Ok(true);
    }
    match value {
        // A symbol serialises to nothing, exactly like `undefined`: `JSON.stringify`
        // drops it from an object and answers `undefined` for it at the top level.
        // A bigint has no JSON form, and the spec makes that an error rather than a
        // silent omission — losing a number is not the same as losing `undefined`.
        Value::BigInt(_) => Err(interp.type_error("BigInt value can't be serialized in JSON")),
        Value::Undefined
        | Value::Symbol(_)
        | Value::Uninitialized
        | Value::Hole
        | Value::CatchOffset(_)
        | Value::ReturnAddress(_) => Ok(false),
        Value::Null => {
            out.push_str("null", interp)?;
            Ok(true)
        }
        Value::Bool(value) => {
            out.push_str(if *value { "true" } else { "false" }, interp)?;
            Ok(true)
        }
        Value::Int(_) | Value::Float(_) => {
            let number = value.to_number();
            // `NaN` and the infinities serialise as `null`.
            if number.is_finite() {
                out.push_str(&number_to_string(number), interp)?;
            } else {
                out.push_str("null", interp)?;
            }
            Ok(true)
        }
        Value::String(text) => {
            write_string(
                text.try_wtf8().map_err(|_| interp.out_of_memory())?,
                out,
                interp,
            )?;
            Ok(true)
        }
        Value::Object(object) => {
            if object.is_callable() {
                return Ok(false);
            }
            // `SerializeJSONProperty`: an object already on the stack is a cycle, and the
            // spec turns that into a `TypeError`. The comparison is by identity, so two
            // separate but equal objects are fine — only a genuine loop is rejected.
            //
            // Checked here rather than in `write_array`/`write_object` so both share one
            // rule, and *before* descending so a self-referential root is caught at depth 1
            // instead of after the first level of recursion.
            if stack.iter().any(|seen| seen.ptr_eq(object)) {
                return Err(interp.type_error("circular reference"));
            }
            interp.try_push(stack, object.clone())?;
            let result = if object.is_array() {
                write_array(
                    interp,
                    &mut Writer {
                        out,
                        indent,
                        depth,
                        stack,
                    },
                    object,
                    replacer,
                )
            } else {
                write_object(
                    interp,
                    &mut Writer {
                        out,
                        indent,
                        depth,
                        stack,
                    },
                    object,
                    replacer,
                )
            };
            stack.pop();
            result?;
            Ok(true)
        }
    }
}

/// `SerializeJSONProperty`'s `toJSON` step, applied once.
fn call_to_json(interp: &mut Interp<'_>, value: &Value, key: &str) -> JsResult<Value> {
    // §25.5.2.2 step 2 covers a BigInt *primitive* as well as an object: `GetV(1n,
    // "toJSON")` reads through `BigInt.prototype`, and the method is called with the
    // primitive as `this` — `value-bigint-tojson-receiver` asserts from inside it that
    // `typeof this` is `"bigint"`.
    let (owner, method) = match value {
        Value::Object(object) => (value.clone(), interp.get_property(object, "toJSON")?),
        Value::BigInt(_) => {
            let Some(proto) = interp.realm.bigint_proto.clone() else {
                return Ok(value.clone());
            };
            // A primitive has no own properties, so the read starts at the prototype while
            // the receiver stays the primitive instead of becoming a fresh wrapper.
            let method = interp.get_property_key_for(
                &proto,
                Some(value),
                &crate::object::PropertyKey::from("toJSON"),
            )?;
            (value.clone(), method)
        }
        _ => return Ok(value.clone()),
    };
    let Some(method) = method else {
        return Ok(value.clone());
    };
    if !matches!(&method, Value::Object(function) if function.is_callable()) {
        return Ok(value.clone());
    }
    interp.call_value(
        method,
        owner,
        vec![interp.box_alloc(interp.try_string(key))?],
    )
}

fn write_array(
    interp: &mut Interp<'_>,
    writer: &mut Writer<'_>,
    array: &Gc<JsObject>,
    replacer: &Replacer,
) -> JsResult<()> {
    let Writer {
        out,
        indent,
        depth,
        stack,
    } = writer;
    let (indent, depth) = (*indent, *depth);
    // `LengthOfArrayLike`. A plain array answers from its slot; a **proxy** over one has no
    // slot of its own, so the length comes through `[[Get]]`, which forwards to the target —
    // reading `array_length()` and defaulting to 0 made
    // `JSON.stringify(new Proxy([0,1], {}))` emit `[]` (`value-array-proxy`).
    let length = match array.array_length() {
        Some(length) => length,
        None => match interp.get_property(array, "length")? {
            None | Some(Value::Undefined) => 0,
            Some(value) => {
                let number = interp.to_js_number(&value)?;
                if number.is_nan() || number <= 0.0 {
                    0
                } else {
                    number.min(9_007_199_254_740_991.0) as usize
                }
            }
        },
    };
    if length == 0 {
        out.push_str("[]", interp)?;
        return Ok(());
    }
    out.push('[', interp)?;
    for index in 0..length {
        if index > 0 {
            out.push(',', interp)?;
        }
        newline(out, indent, depth + 1, interp)?;
        // `[[Get]]`, not the element vector: an accessor defined on an index lives in the
        // property table and the slot it shadows is a hole, so reading the vector directly
        // printed `null` for `Object.defineProperty(a, "0", {get})`.
        let element = match array.array_get(index) {
            Some(Value::Hole) | None => interp
                .get_property_key(array, &PropertyKey::from(index.to_string()))?
                .unwrap_or(Value::Undefined),
            Some(value) => value,
        };
        // A hole or an unserialisable element becomes `null`, because an array's
        // positions are part of its meaning.
        if !write_value(
            interp,
            &mut Writer {
                out,
                indent,
                depth: depth + 1,
                stack,
            },
            &Value::Object(array.clone()),
            &element,
            &index.to_string(),
            replacer,
        )? {
            out.push_str("null", interp)?;
        }
    }
    newline(out, indent, depth, interp)?;
    out.push(']', interp)?;
    Ok(())
}

fn write_object(
    interp: &mut Interp<'_>,
    writer: &mut Writer<'_>,
    object: &Gc<JsObject>,
    replacer: &Replacer,
) -> JsResult<()> {
    let Writer {
        out,
        indent,
        depth,
        stack,
    } = writer;
    let (indent, depth) = (*indent, *depth);
    // Enumerable own keys in the spec's order, skipping keys whose values do not
    // serialise (a function-valued property is omitted, not `null`).
    //
    // Through `[[OwnPropertyKeys]]` and `[[GetOwnProperty]]`, so a proxy serialises as
    // its handler describes it: reading the property table directly made
    // `JSON.stringify(proxy)` emit `{}` for every proxy.
    let mut keys: Vec<crate::object::PropertyKey> = Vec::new();
    // With an array replacer the walk order is the replacer's, and an own key it does not
    // name is never visited at all.
    if let Some(list) = replacer.property_list() {
        for name in list {
            interp.try_push(&mut keys, crate::object::PropertyKey::from(name.as_str()))?;
        }
    }
    let candidates: Vec<crate::object::PropertyKey> = if replacer.property_list().is_some() {
        Vec::new()
    } else {
        interp.object_own_property_keys(object)?
    };
    // One pass for the enumerability of every candidate key: asking
    // `[[GetOwnProperty]]` per key scans `props` per key, so an object with N properties
    // was O(N²) here, exactly as `Object.keys` was.
    let snapshot = interp.object_own_property_snapshot(object, &candidates);
    // The candidate position each emitted key came from, so its value can be read
    // against the same snapshot (`None` for a replacer-named key, which is not in the
    // candidate list).
    let mut key_positions: Vec<Option<usize>> = Vec::with_capacity(keys.len());
    let extra = keys.len();
    for _ in 0..extra {
        key_positions.push(None);
    }
    for (index, key) in candidates.iter().enumerate() {
        if key.is_symbol() {
            // A symbol-keyed property is invisible to `JSON.stringify`.
            continue;
        }
        let enumerable = interp
            .object_snapshot_own_property(object, &snapshot, index, key)?
            .is_some_and(|property| property.enumerable);
        if enumerable {
            interp.try_push(&mut keys, key.clone())?;
            key_positions.push(Some(index));
        }
    }
    let mut written = 0usize;
    let mut body = Buffer::new();
    for (key, candidate_index) in keys.into_iter().zip(key_positions) {
        // Two views of the same key: the replacer's plumbing takes a `&str` (it compares
        // against the replacer array and hands the key to a user function), while the
        // emitted JSON must keep the key's own code units — a key may hold an unpaired
        // surrogate, and flattening it here would print a different property name.
        let key_text = match key.as_str() {
            Some(text) => {
                let mut owned = String::new();
                owned
                    .try_reserve(text.len())
                    .map_err(|_| interp.out_of_memory())?;
                owned.push_str(text);
                owned
            }
            None => String::new(),
        };
        // §25.5.2.1 step 8.a is `SerializeJSONProperty(P, value)`, which begins with
        // `Get(holder, P)`: a key deleted between the snapshot and now reads as `undefined`
        // and still goes through `toJSON` and the replacer, which may put it back
        // (`replacer-function-object-deleted-property`). Skipping the missing key instead
        // dropped it from the output.
        let value = match candidate_index {
            Some(index) => interp
                .object_snapshot_get_property(object, &snapshot, index, &key)?
                .unwrap_or(Value::Undefined),
            None => interp
                .get_property_key(object, &key)?
                .unwrap_or(Value::Undefined),
        };
        let mut piece = Buffer::new();
        // Render the value first so an unrepresentable one can be skipped whole.
        if !write_value(
            interp,
            &mut Writer {
                out: &mut piece,
                indent,
                depth: depth + 1,
                stack,
            },
            &Value::Object(object.clone()),
            &value,
            &key_text,
            replacer,
        )? {
            continue;
        }
        if written > 0 {
            body.push(',', interp)?;
        }
        newline(&mut body, indent, depth + 1, interp)?;
        if let Some(key_json) = key.as_wtf8() {
            write_string(key_json, &mut body, interp)?;
        }
        body.push(':', interp)?;
        if !indent.is_empty() {
            body.push(' ', interp)?;
        }
        body.push_str(&piece.into_string(), interp)?;
        written += 1;
    }
    if written == 0 {
        out.push_str("{}", interp)?;
        return Ok(());
    }
    out.push('{', interp)?;
    out.push_str(&body.into_string(), interp)?;
    newline(out, indent, depth, interp)?;
    out.push('}', interp)?;
    Ok(())
}

/// Emit the indentation for one level, or nothing when not pretty-printing.
fn newline(out: &mut Buffer, indent: &str, depth: usize, interp: &mut Interp<'_>) -> JsResult<()> {
    if indent.is_empty() {
        return Ok(());
    }
    out.push('\n', interp)?;
    for _ in 0..depth {
        out.push_str(indent, interp)?;
    }
    Ok(())
}

/// Write `text` as a JSON string literal.
///
/// The escapes are the spec's twenty-odd: the two mandatory ones, the two that are
/// required for well-formed JSON in a script (`\u2028`/`\u2029`), and control
/// characters below `0x20` as `\u00XX`.
fn write_string(
    text: &crate::value::Wtf8,
    out: &mut Buffer,
    interp: &mut Interp<'_>,
) -> JsResult<()> {
    out.push('"', interp)?;
    // Code *units*, because a string may hold an unpaired surrogate and JSON requires one
    // to be written as `\udXXX` rather than dropped or replaced by U+FFFD. A valid pair is
    // folded back into its astral character, which is what the reference prints and what
    // keeps well-formed text readable in the output.
    let units = try_wtf8_to_units(text).map_err(|_| interp.out_of_memory())?;
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        if (0xD800..0xDC00).contains(&unit)
            && let Some(&low) = units.get(index + 1)
            && (0xDC00..0xE000).contains(&low)
        {
            let code = 0x10000 + ((u32::from(unit) - 0xD800) << 10) + (u32::from(low) - 0xDC00);
            write_char(char::from_u32(code).unwrap_or('\u{fffd}'), out, interp)?;
            index += 2;
            continue;
        }
        if (0xD800..0xE000).contains(&unit) {
            out.push_escape_u16(unit, interp)?;
            index += 1;
            continue;
        }
        write_char(
            char::from_u32(u32::from(unit)).unwrap_or('\u{fffd}'),
            out,
            interp,
        )?;
        index += 1;
    }
    out.push('"', interp)?;
    Ok(())
}

/// One non-surrogate code unit's escape.
fn write_char(character: char, out: &mut Buffer, interp: &mut Interp<'_>) -> JsResult<()> {
    match character {
        '"' => out.push_str("\\\"", interp),
        '\\' => out.push_str("\\\\", interp),
        '\n' => out.push_str("\\n", interp),
        '\r' => out.push_str("\\r", interp),
        '\t' => out.push_str("\\t", interp),
        '\u{8}' => out.push_str("\\b", interp),
        '\u{c}' => out.push_str("\\f", interp),
        c if (c as u32) < 0x20 => out.push_escape_u16(c as u16, interp),
        c => out.push(c, interp),
    }
}

/// `JSON.rawJSON(value)` — a value whose JSON spelling is given verbatim.
///
/// The point is round-tripping what a JS number cannot hold: `JSON.stringify` of
/// `JSON.rawJSON("9007199254740993")` emits exactly those digits instead of the
/// `9007199254740992` the double rounds to.
///
/// The argument must stringify to a single JSON **primitive**. `"[1]"`, `"{}"` and `"1 2"`
/// are all `SyntaxError`s — "a parser accepted this text" is weaker than the spec, which
/// asks for exactly one primitive parse node.
fn raw_json(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    // `ToString` first, so a symbol is a `TypeError` (from the conversion) rather than a
    // `SyntaxError` about the text it never produced.
    let text = interp.checked_to_string(&arg(args, 0))?;
    if text.is_empty() || !is_json_primitive_text(&text) {
        return Err(crate::interp::Signal::Throw(
            interp.make_error("SyntaxError", "invalid JSON primitive"),
        ));
    }
    // `OrdinaryObjectCreate(null)`: a data key called `toString` must not collide with a
    // method, and the suite asserts the prototype is `null` and that `rawJSON` is the only
    // own property.
    let object = interp.box_alloc(interp.try_new_object(None))?;
    object.define(
        "rawJSON",
        Property::with_attributes(interp.box_alloc(interp.try_string(text))?, true, true),
    );
    // Not a visible property: `[[IsRawJSON]]` has to be unforgeable, or
    // `JSON.isRawJSON({rawJSON: "123"})` would answer `true`.
    interp.internal_set(&object, "_is_raw_json", Value::Bool(true));
    Ok(Value::Object(object))
}

/// Whether `text` is exactly one JSON primitive: a number, a string, `true`, `false` or
/// `null`, with no surrounding whitespace.
///
/// Reuses the real parser rather than a hand-rolled accept/reject, so `"1e"`, `"01"` and
/// `"\u12"` are rejected for the same reasons `JSON.parse` rejects them. The extension flag
/// is off: `rawJSON(Infinity)` must be a `SyntaxError`.
fn is_json_primitive_text(text: &str) -> bool {
    let mut parser = Parser {
        bytes: text.as_bytes(),
        text,
        position: 0,
        ext: false,
        // No reviver can ever see this tree, so there is nothing to record.
        track: false,
        last_span: (0, 0),
    };
    json_primitive_text(&mut parser)
}

/// The parser half of [`is_json_primitive_text`], split out so it can run without an
/// `Interp`.
///
/// `Parser::value_inner` needs an `Interp` for the string and container cases. A scan that
/// answers the same question without allocating is 30 lines and avoids the interpreter
/// entirely, so it cannot run a getter or grow the heap.
fn json_primitive_text(parser: &mut Parser<'_>) -> bool {
    let text = parser.text;
    if text.is_empty() || text.trim() != text {
        return false;
    }
    // A string literal: quoted, and the closing quote is the last byte.
    if text.starts_with('"') {
        if !text.ends_with('"') || text.len() < 2 {
            return false;
        }
        return valid_json_string(&text[1..text.len() - 1]);
    }
    if text == "true" || text == "false" || text == "null" {
        return true;
    }
    parser.position = 0;
    parser.number().is_ok() && parser.position == text.len()
}

/// Whether `body` is a run of JSON string content: no raw control characters, no lone
/// backslash, and every `\u` escape followed by four hex digits.
fn valid_json_string(body: &str) -> bool {
    let bytes = body.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'"' => return false,
            b'\\' => {
                index += 1;
                match bytes.get(index) {
                    Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => index += 1,
                    Some(b'u') => {
                        index += 1;
                        for _ in 0..4 {
                            match bytes.get(index) {
                                Some(byte) if byte.is_ascii_hexdigit() => index += 1,
                                _ => return false,
                            }
                        }
                    }
                    _ => return false,
                }
            }
            byte if byte < 0x20 => return false,
            byte => index += utf8_len(byte),
        }
    }
    true
}

fn utf8_len(first: u8) -> usize {
    match first {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    }
}

/// `JSON.isRawJSON(value)` — true only for an object carrying `[[IsRawJSON]]`.
fn is_raw_json(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let is_raw = match arg(args, 0) {
        Value::Object(object) => interp
            .internal_get(&object, "_is_raw_json")
            .is_some_and(|marker| marker.to_boolean()),
        _ => false,
    };
    Ok(Value::Bool(is_raw))
}

// ---------------------------------------------------------------------------
// parse
// ---------------------------------------------------------------------------

/// Parse `text`, either as RFC 8259 JSON or in the extended dialect.
///
/// The extended dialect is what the reference calls `JS_PARSE_JSON_EXT`: the same parser
/// with a flag, not a separate parser and not a pre-processing pass. It is exposed to
/// scripts only through `std.parseExtJSON`, so `JSON.parse` stays strict.
pub fn parse_text(interp: &mut Interp<'_>, text: &str, ext: bool) -> JsResult<Value> {
    parse_text_tracking(interp, text, ext, false)
}

/// [`parse_text`], optionally recording each primitive's source text.
///
/// The public `parse_text` never tracks: `std.parseExtJSON` has no reviver, so the source
/// table would always be dead weight.
fn parse_text_tracking(
    interp: &mut Interp<'_>,
    text: &str,
    ext: bool,
    track: bool,
) -> JsResult<Value> {
    let mut parser = Parser {
        bytes: text.as_bytes(),
        text,
        position: 0,
        ext,
        track,
        last_span: (0, 0),
    };
    parser.skip_whitespace();
    let value = match parser.value(interp) {
        Ok(value) => value,
        Err(error) => {
            return Err(crate::interp::Signal::Throw(json_error(
                interp, text, error,
            )));
        }
    };
    parser.skip_whitespace();
    if parser.position != parser.bytes.len() {
        return Err(crate::interp::Signal::Throw(json_error(
            interp,
            text,
            JsonError {
                message: "unexpected data after JSON value".to_string(),
                offset: parser.position,
            },
        )));
    }
    Ok(value)
}

fn parse(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    // `ToString(text)` — through `ToPrimitive`, so an object with a `toString` is parsed
    // from what that returns (and a symbol is a `TypeError`, not a `SyntaxError`).
    //
    // `Value::to_js_string` is the total convertor, and using it here made
    // `JSON.parse({toString: () => '"s"'})` a `SyntaxError`: the object's own spelling is
    // `[object Object]`, which no parser accepts.
    let text = interp.checked_to_string(&arg(args, 0))?;
    // The second argument rewrites the parsed tree bottom-up. Ignoring it made
    // `JSON.parse('{"a":1}', (k, v) => v * 2).a` answer `1`.
    let reviver = arg(args, 1);
    let is_reviver = matches!(&reviver, Value::Object(function) if function.is_callable());
    // Source text is only recorded when a reviver can observe it: `context.source` is the
    // one place the original spelling of a number survives (`1.0` parses to `1` but its
    // source is `"1.0"`), and without a reviver there is nobody to ask.
    let value = parse_text_tracking(interp, &text, false, is_reviver)?;
    if !is_reviver {
        return Ok(value);
    }
    // `InternalizeJSONProperty` starts from `{"": value}`, so the root is visited last and
    // may itself be replaced.
    let root = make_root_holder(interp, &value)?;
    let Value::Object(root) = &root else {
        return Ok(value);
    };
    // A primitive root has no container to carry its source, so it goes on the holder
    // under the empty key — which is the key the reviver sees for the root.
    if value.as_object().is_none() {
        let table = interp.box_alloc(interp.try_new_object(None))?;
        table.define_data("", interp.box_alloc(interp.try_string(text.trim()))?);
        interp.internal_set(root, "_json_source", Value::Object(table));
        let parsed = interp.box_alloc(interp.try_new_object(None))?;
        parsed.define_data("", value.clone());
        interp.internal_set(root, "_json_parsed", Value::Object(parsed));
    }
    internalize_json_property(interp, root, "", &reviver)
}

/// `CreateDataProperty`, which differs from `Set` in exactly the case a reviver hits: an
/// existing non-configurable property keeps its value instead of being overwritten, and the
/// refusal is not an error.
fn create_data_property(
    interp: &mut Interp<'_>,
    object: &Gc<JsObject>,
    key: &str,
    value: Value,
) -> JsResult<()> {
    let key = crate::object::PropertyKey::from(key);
    // A property that already exists and cannot be redefined keeps its old value: the
    // definition is refused rather than applied. `Object.defineProperty` would report that
    // refusal through its return value, but here a reviver that froze a property while
    // visiting an earlier key must simply see it stay frozen.
    if interp
        .object_get_own_property(object, &key)?
        .is_some_and(|existing| !existing.configurable)
    {
        return Ok(());
    }
    let property = crate::object::Property {
        value: Some(value),
        writable: true,
        enumerable: true,
        configurable: true,
        ..crate::object::Property::default()
    };
    interp.object_define_own_property(object, &key, property)?;
    Ok(())
}

/// `InternalizeJSONProperty`: call the reviver on every property, depth first, and drop the
/// ones it answers `undefined` for.
fn internalize_json_property(
    interp: &mut Interp<'_>,
    holder: &Gc<JsObject>,
    key: &str,
    reviver: &Value,
) -> JsResult<Value> {
    let Some(value) = interp.get_property(holder, key)? else {
        return Ok(Value::Undefined);
    };
    // Arrays are walked by index and objects by their enumerable own keys; a primitive has
    // nothing to walk, so it goes straight to the call.
    if let Value::Object(object) = &value {
        if object.is_array() {
            // §25.5.1.1 step 2.a.i: `LengthOfArrayLike(val)`, which is `Get(val, "length")`
            // followed by `ToLength` — both script-visible. Reading the internal slot
            // instead answered `0` for a **proxy** over an array (whose own slot is empty),
            // so the walk skipped an element entirely: `reviver-array-delete-err` plants a
            // proxy in the array and expects its `deleteProperty` trap to run. A `length`
            // getter or a `valueOf` in the length likewise has to run
            // (`reviver-array-length-get-err`, `reviver-array-length-coerce-err`).
            let length = match interp.get_property(object, "length")? {
                None | Some(Value::Undefined) => 0,
                Some(value) => {
                    let number = interp.to_js_number(&value)?;
                    if number.is_nan() || number <= 0.0 {
                        0
                    } else {
                        number.min(9_007_199_254_740_991.0) as usize
                    }
                }
            };
            for index in 0..length {
                let element_key = index.to_string();
                let replaced = internalize_json_property(interp, object, &element_key, reviver)?;
                if matches!(replaced, Value::Undefined) {
                    interp.delete_property(object, &element_key)?;
                } else {
                    // `CreateDataProperty`, not `Set`: when the property already exists and
                    // refuses redefinition the new value is dropped. A reviver that froze a
                    // property while visiting an earlier key must not have it overwritten by
                    // a later branch.
                    create_data_property(interp, object, &element_key, replaced)?;
                }
            }
        } else {
            for name in interp.object_own_property_keys(object)? {
                let Some(name) = name.as_str() else {
                    continue;
                };
                let name = name.to_string();
                let replaced = internalize_json_property(interp, object, &name, reviver)?;
                if matches!(replaced, Value::Undefined) {
                    interp.delete_property(object, &name)?;
                } else {
                    create_data_property(interp, object, &name, replaced)?;
                }
            }
        }
    }
    // `context`: a plain object, with `source` **only** when the value is a primitive
    // (§`InternalizeJSONProperty`). The property is created with
    // `CreateDataProperty`-attributes — writable, enumerable, configurable — which the
    // suite checks one by one.
    let context =
        interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;
    if value.as_object().is_none()
        && let Some(source) = json_source_of(interp, holder, key)
    {
        context.define("source", Property::with_attributes(source, true, true));
    }
    interp.call_value(
        reviver.clone(),
        Value::Object(holder.clone()),
        vec![
            interp.box_alloc(interp.try_string(key))?,
            value,
            Value::Object(context),
        ],
    )
}

/// The source text recorded for `holder[key]`, if any.
///
/// The record is only good while the property still holds the value that was parsed:
/// `InternalizeJSONProperty` reads `val` back with `Get`, so a reviver that has already
/// overwritten a later key leaves nothing to attach a source to, and
/// `reviver-forward-modifies-object` asserts exactly that (`this[1] = 42` makes the source
/// of key `"1"` `undefined`). The parsed value is kept alongside the text, in a second
/// hidden table, and compared by `SameValue`.
fn json_source_of(interp: &mut Interp<'_>, holder: &Gc<JsObject>, key: &str) -> Option<Value> {
    let table = interp.internal_get(holder, "_json_source")?;
    let table = table.as_object()?;
    let source = table.own_property(key)?.value?;
    let parsed = interp.internal_get(holder, "_json_parsed")?;
    let parsed = parsed.as_object()?.own_property(key)?.value?;
    // `[[GetOwnProperty]]`, not the property table: an array keeps its elements outside
    // that table, so `own_property("0")` answered `None` for every array element.
    let key = crate::object::PropertyKey::from(key);
    let current = interp.object_get_own_property(holder, &key).ok()??.value?;
    current.same_value(&parsed).then_some(source)
}

/// A `SyntaxError` that reports where in the JSON text parsing failed.
///
/// The reference builds these with an explicit position, so the trace starts with
/// `    at <input>:line:column` — the position inside the text — and only then lists
/// the caller. `<input>` is the reference's placeholder for text that came from a
/// string rather than a file, so it is kept even when the caller is a real script.
fn json_error(interp: &mut Interp<'_>, text: &str, error: JsonError) -> Value {
    let (line, column) = line_and_column(text, error.offset);
    let trace = format!("    at <input>:{line}:{column}\n{}", interp.stack_trace());
    let value = interp.make_error("SyntaxError", &error.message);
    if let Value::Object(object) = &value {
        let text = interp.string(trace);
        object.define(
            "stack",
            crate::object::Property::with_attributes(text, true, true),
        );
    }
    value
}

/// The 1-based line and column of `offset` in `text`.
///
/// Columns count UTF-16 code units, like every other position in this engine, so a
/// character outside the BMP counts twice.
fn line_and_column(text: &str, offset: usize) -> (usize, usize) {
    let before = &text[..offset.min(text.len())];
    let line = before.matches('\n').count() + 1;
    let line_start = before.rfind('\n').map_or(0, |index| index + 1);
    let column = before[line_start..].encode_utf16().count() + 1;
    (line, column)
}

/// A JSON syntax error and where in the JSON text it happened.
///
/// The offset is what lets `JSON.parse` report a position the way the reference does:
/// its stack starts with the line and column inside the *text being parsed*, not with
/// the caller's frame.
struct JsonError {
    message: String,
    offset: usize,
}

struct Parser<'a> {
    bytes: &'a [u8],
    text: &'a str,
    position: usize,
    /// Whether the extended dialect is in force. Every relaxation below is gated on it, so
    /// `JSON.parse` keeps rejecting what RFC 8259 rejects.
    ext: bool,
    /// Whether to record the source text of primitive values.
    ///
    /// Only needed when a reviver is present, because `reviver(key, value, {source})` is the
    /// one place the text is observable. Recording is on the *parser* rather than a second
    /// pass so the slice is exact: a re-parse would have to guess, and `1.0` versus `1`
    /// would be a coin flip.
    track: bool,
    /// The byte span of the value [`Parser::value`] returned most recently.
    last_span: (usize, usize),
}

/// Whether `text` matches RFC 8259's `number` production exactly.
///
/// (RFC 8259 §6: `int` is `0` or a nonzero digit followed by digits, `frac` needs a digit
/// after the point, and `exp` needs one after the `e`.)
fn is_rfc_number(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0;
    if bytes.first() == Some(&b'-') {
        index += 1;
    }
    // `int`: a lone `0`, or a nonzero digit and then any digits.
    match bytes.get(index) {
        Some(b'0') => index += 1,
        Some(b'1'..=b'9') => {
            index += 1;
            while bytes.get(index).is_some_and(u8::is_ascii_digit) {
                index += 1;
            }
        }
        _ => return false,
    }
    // `frac`: the point needs at least one digit after it.
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        let digits = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if index == digits {
            return false;
        }
    }
    // `exp`: likewise.
    if matches!(bytes.get(index), Some(b'e' | b'E')) {
        index += 1;
        if matches!(bytes.get(index), Some(b'+' | b'-')) {
            index += 1;
        }
        let digits = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if index == digits {
            return false;
        }
    }
    index == bytes.len()
}

/// Whether `byte` may start a bare identifier key: the reference's `TOK_IDENT` start set.
fn is_identifier_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$'
}

impl Parser<'_> {
    /// An error blamed on the parser's current position.
    fn error<T>(&self, message: impl Into<String>) -> Result<T, JsonError> {
        Err(JsonError {
            message: message.into(),
            offset: self.position,
        })
    }

    fn skip_whitespace(&mut self) {
        loop {
            while let Some(byte) = self.bytes.get(self.position) {
                match byte {
                    b' ' | b'\t' | b'\n' | b'\r' => self.position += 1,
                    // `JSONWhitespace` does not match <VT> or <FF>; the extended dialect
                    // does, so `formfeed` and `vertical tab` count as space there.
                    b'\x0b' | b'\x0c' if self.ext => self.position += 1,
                    _ => break,
                }
            }
            // Comments are whitespace in the extended dialect, and they may abut each other,
            // so this is a loop rather than one check.
            if !self.ext || !self.skip_one_comment() {
                return;
            }
        }
    }

    /// Skip one `/* … */` or `// …` comment, reporting whether there was one.
    ///
    /// An unterminated block comment leaves the position at the end, so the caller reports
    /// "unexpected end of JSON input" instead of silently accepting a truncated document.
    fn skip_one_comment(&mut self) -> bool {
        if self.bytes.get(self.position) != Some(&b'/') {
            return false;
        }
        match self.bytes.get(self.position + 1) {
            Some(b'*') => {
                self.position += 2;
                while self.position < self.bytes.len() {
                    if self.bytes[self.position..].starts_with(b"*/") {
                        self.position += 2;
                        return true;
                    }
                    self.position += 1;
                }
                true
            }
            Some(b'/') => {
                self.position += 2;
                // A line comment ends at CR, LF, or a Unicode line separator.
                while let Some(character) = self.text[self.position..].chars().next() {
                    if matches!(character, '\r' | '\n' | '\u{2028}' | '\u{2029}') {
                        break;
                    }
                    self.position += character.len_utf8();
                }
                true
            }
            _ => false,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.position).copied()
    }

    fn value(&mut self, interp: &mut Interp<'_>) -> Result<Value, JsonError> {
        self.skip_whitespace();
        let start = self.position;
        let value = self.value_inner(interp)?;
        self.last_span = (start, self.position);
        Ok(value)
    }

    /// The source text of the value at `span`, when tracking is on.
    fn source_of(&self, span: (usize, usize)) -> Option<String> {
        if !self.track {
            return None;
        }
        self.text.get(span.0..span.1).map(str::to_string)
    }

    fn value_inner(&mut self, interp: &mut Interp<'_>) -> Result<Value, JsonError> {
        match self.peek() {
            None => self.error("unexpected end of JSON input"),
            Some(b'{') => self.object(interp),
            Some(b'[') => self.array(interp),
            Some(b'"') => Ok(interp.string(self.string()?)),
            // A single-quoted string is only a value in the extended dialect.
            Some(b'\'') if self.ext => Ok(interp.string(self.string()?)),
            Some(b't') => self.literal("true", Value::Bool(true)),
            Some(b'f') => self.literal("false", Value::Bool(false)),
            Some(b'n') => self.literal("null", Value::Null),
            // The extended dialect starts a number at `.` (as in `.1`) and at `+`.
            Some(b'.') if self.ext => self.number(),
            Some(b'+') if self.ext => self.number(),
            Some(_) => self.number(),
        }
    }

    fn literal(&mut self, word: &str, value: Value) -> Result<Value, JsonError> {
        if self.text[self.position..].starts_with(word) {
            self.position += word.len();
            Ok(value)
        } else {
            self.error("unexpected token")
        }
    }

    fn number(&mut self) -> Result<Value, JsonError> {
        // RFC 8259 has a number start with `-` or a digit, and the scan below is happy to
        // take a leading `+` or `.` — which `f64::from_str` then accepts. Without this
        // guard `JSON.parse("+1")` and `JSON.parse(".1")` succeeded, which they must not.
        // The extended dialect allows both, so those two are gated on `ext`.
        // The extended dialect is checked by its own parser below: `Infinity` and `NaN`
        // start with letters, and `+` and `.` are legal there, so a first-character rule
        // would reject exactly the values it is meant to add.
        if !self.ext {
            match self.peek() {
                Some(b'-') | Some(b'0'..=b'9') => {}
                _ => return self.error("unexpected token in number"),
            }
        }
        let start = self.position;
        if matches!(self.peek(), Some(b'-')) || (self.ext && matches!(self.peek(), Some(b'+'))) {
            self.position += 1;
        }
        if self.ext {
            let negative = self.bytes.get(start) == Some(&b'-');
            // `Infinity` and `NaN` are only reachable after the sign has been consumed, so
            // `-Infinity` and `+NaN` fall out for free — same order as the reference.
            if self.rest().starts_with("Infinity") {
                self.position += "Infinity".len();
                return Ok(Value::Float(if negative {
                    f64::NEG_INFINITY
                } else {
                    f64::INFINITY
                }));
            }
            if self.rest().starts_with("NaN") {
                self.position += "NaN".len();
                // The sign does not survive: `-NaN` is still `NaN`, which is why the
                // reference's own test only checks `isNaN` for the signed forms.
                return Ok(Value::Float(f64::NAN));
            }
            // Radix prefixes. The reference accepts all three, though its comment only
            // mentions hexadecimal and octal.
            if self.bytes.get(self.position) == Some(&b'0') {
                let radix = match self.bytes.get(self.position + 1) {
                    Some(b'x' | b'X') => Some(16u32),
                    Some(b'o' | b'O') => Some(8),
                    Some(b'b' | b'B') => Some(2),
                    _ => None,
                };
                if let Some(radix) = radix {
                    self.position += 2;
                    let digits = self.position;
                    while self
                        .peek()
                        .is_some_and(|byte| (byte as char).is_digit(radix))
                    {
                        self.position += 1;
                    }
                    if self.position == digits {
                        return self.error("unexpected token in number");
                    }
                    let magnitude = u64::from_str_radix(&self.text[digits..self.position], radix)
                        .map(|value| value as f64)
                        .unwrap_or(f64::NAN);
                    return Ok(Value::Float(if negative { -magnitude } else { magnitude }));
                }
            }
        }
        while let Some(byte) = self.peek() {
            match byte {
                b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-' => self.position += 1,
                _ => break,
            }
        }
        let text = &self.text[start..self.position];
        // The scan above is a *character-class* run, and `f64::from_str` is more permissive
        // than RFC 8259: it takes `01`, `1.` and `-01`, all of which the grammar rejects
        // (`int` is `0` or a nonzero digit followed by digits; `frac` needs a digit after the
        // point). Left unguarded, `JSON.parse("01")` answered `1` where the reference throws.
        //
        // Only in the strict dialect: the extended one is deliberately loose, and its own
        // callers (`std.parseExtJSON`) want `+1` and `.5`.
        if !self.ext && !is_rfc_number(text) {
            return self.error("invalid number");
        }
        text.parse::<f64>()
            .map(Value::Float)
            .map_err(|_| JsonError {
                message: "invalid number".to_string(),
                offset: start,
            })
    }

    /// The text from the current position to the end.
    fn rest(&self) -> &str {
        &self.text[self.position.min(self.text.len())..]
    }

    fn string(&mut self) -> Result<String, JsonError> {
        // The opening quote is already known to be there. `'` only reaches here in the
        // extended dialect; the callers check.
        let separator = self.peek().unwrap_or(b'"');
        self.position += 1;
        let mut out = String::new();
        loop {
            let Some(byte) = self.peek() else {
                return self.error("unterminated string");
            };
            match byte {
                _ if byte == separator => {
                    self.position += 1;
                    return Ok(out);
                }
                // A raw control character is not allowed in a JSON string: it has to be
                // escaped. Accepting one made `JSON.parse('"a<TAB>b"')` succeed where the
                // grammar requires a `SyntaxError`.
                0x00..=0x1F => {
                    return self.error("control character in string");
                }
                b'\\' => {
                    self.position += 1;
                    let Some(escape) = self.peek() else {
                        return self.error("unterminated escape");
                    };
                    self.position += 1;
                    let start_of_escape = self.position - 1;
                    match escape {
                        // An escaped delimiter, and only the delimiter: `\"` inside a
                        // single-quoted string is a bad escape in the reference too.
                        b'"' if separator == b'"' => out.push('"'),
                        b'\'' if separator == b'\'' => out.push('\''),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        // `\v` is not a JSON escape; the extended dialect adds it.
                        b'v' if self.ext => out.push('\u{b}'),
                        // A backslash before a newline continues the string on the next
                        // line, dropping both characters. Only `\n`: `\r\n` is not
                        // handled, matching `json_parse_string`.
                        b'\n' if self.ext => {}
                        b'u' => {
                            let end = self.position + 4;
                            if end > self.bytes.len() {
                                return self.error("truncated \\u escape");
                            }
                            let hex = &self.text[self.position..end];
                            let unit = u16::from_str_radix(hex, 16).map_err(|_| JsonError {
                                message: "invalid \\u escape".to_string(),
                                offset: start_of_escape,
                            })?;
                            self.position = end;
                            // A surrogate pair arrives as two escapes; reassemble it.
                            if (0xd800..0xdc00).contains(&unit)
                                && self.text[self.position..].starts_with("\\u")
                            {
                                let tail_end = self.position + 6;
                                if tail_end <= self.bytes.len() {
                                    let low = u16::from_str_radix(
                                        &self.text[self.position + 2..tail_end],
                                        16,
                                    )
                                    .unwrap_or(0);
                                    if (0xdc00..0xe000).contains(&low) {
                                        let combined = 0x10000
                                            + ((unit as u32 - 0xd800) << 10)
                                            + (low as u32 - 0xdc00);
                                        out.push(char::from_u32(combined).unwrap_or('\u{fffd}'));
                                        self.position = tail_end;
                                        continue;
                                    }
                                }
                            }
                            out.push(char::from_u32(unit as u32).unwrap_or('\u{fffd}'));
                        }
                        // The offending character is the one just consumed, so the
                        // position has to step back over it.
                        other => {
                            return Err(JsonError {
                                message: format!("invalid escape \\{}", other as char),
                                offset: self.position - 1,
                            });
                        }
                    }
                }
                _ => {
                    // Copy one whole UTF-8 character so multi-byte text survives.
                    let rest = &self.text[self.position..];
                    let character = rest.chars().next().ok_or_else(|| JsonError {
                        message: "invalid UTF-8".to_string(),
                        offset: self.position,
                    })?;
                    out.push(character);
                    self.position += character.len_utf8();
                }
            }
        }
    }

    /// A bare identifier used as a property key.
    ///
    /// The reference runs this through the full JS identifier tables, so it accepts non-ASCII
    /// letters. `is_alphanumeric` covers the same ground without pulling those tables into
    /// the JSON parser; an identifier the two disagree about would have to start with a
    /// non-ASCII, non-letter character, which no realistic config file does.
    fn identifier(&mut self) -> Result<String, JsonError> {
        let start = self.position;
        while self
            .text
            .get(start..)
            .and_then(|rest| rest.chars().next())
            .is_some_and(|_| self.position < self.text.len())
        {
            let character = self.text[self.position..]
                .chars()
                .next()
                .expect("the loop condition checked");
            let keep = if self.position == start {
                is_identifier_start(character as u32 as u8)
                    || character.is_alphabetic()
                    || character == '_'
                    || character == '$'
            } else {
                character.is_alphanumeric() || character == '_' || character == '$'
            };
            if !keep {
                break;
            }
            self.position += character.len_utf8();
        }
        if self.position == start {
            return self.error("expected an identifier");
        }
        Ok(self.text[start..self.position].to_string())
    }

    fn array(&mut self, interp: &mut Interp<'_>) -> Result<Value, JsonError> {
        self.position += 1;
        let mut elements = Vec::new();
        // `key -> source` for the primitive children only. An array or object child gets no
        // `source` at all, per `CreateJSONParseRecord`'s "if value is not an Object".
        let mut sources: Vec<String> = Vec::new();
        self.skip_whitespace();
        if matches!(self.peek(), Some(b']')) {
            self.position += 1;
            return Ok(Value::Object(interp.new_array(elements)));
        }
        loop {
            let value = self.value(interp)?;
            let source = if value.as_object().is_none() {
                self.source_of(self.last_span)
            } else {
                None
            };
            sources.push(source.unwrap_or_default());
            elements.push(value);
            self.skip_whitespace();
            match self.peek() {
                Some(b',') => {
                    self.position += 1;
                    // A trailing comma closes the array in the extended dialect.
                    self.skip_whitespace();
                    if self.ext && matches!(self.peek(), Some(b']')) {
                        self.position += 1;
                        return Ok(self.finish_array(interp, elements, sources));
                    }
                }
                Some(b']') => {
                    self.position += 1;
                    return Ok(self.finish_array(interp, elements, sources));
                }
                _ => return self.error("expected ',' or ']'"),
            }
        }
    }

    /// Attach the `key -> source` table to a parsed array, under a hidden slot.
    ///
    /// A slot rather than a visible property: `Object.keys`/`JSON.stringify`/`for...in` must
    /// not see it, and `assertOnlyOwnProperties` in the test suite checks exactly that the
    /// parsed objects have no extra own properties.
    fn finish_array(
        &self,
        interp: &mut Interp<'_>,
        elements: Vec<Value>,
        sources: Vec<String>,
    ) -> Value {
        let table = interp.new_object(None);
        let parsed = interp.new_object(None);
        let mut recorded = false;
        for (index, (element, source)) in elements.iter().zip(sources).enumerate() {
            if source.is_empty() {
                continue;
            }
            recorded = true;
            let name = index.to_string();
            table.define_data(&name, interp.string(source));
            // The value the source belongs to, so a reviver that has since overwritten the
            // element can be told there is nothing to report.
            parsed.define_data(&name, element.clone());
        }
        let array = interp.new_array(elements);
        if recorded {
            interp.internal_set(&array, "_json_source", Value::Object(table));
            interp.internal_set(&array, "_json_parsed", Value::Object(parsed));
        }
        Value::Object(array)
    }

    /// [`Parser::finish_array`] for objects, whose keys may be arbitrary strings.
    fn attach_sources(
        &self,
        interp: &mut Interp<'_>,
        object: &Gc<JsObject>,
        sources: Vec<(String, Value, String)>,
    ) {
        if sources.is_empty() {
            return;
        }
        let table = interp.new_object(None);
        let parsed = interp.new_object(None);
        for (key, value, source) in sources {
            table.define_data(&key, interp.string(source));
            parsed.define_data(&key, value);
        }
        interp.internal_set(object, "_json_source", Value::Object(table));
        interp.internal_set(object, "_json_parsed", Value::Object(parsed));
    }

    fn object(&mut self, interp: &mut Interp<'_>) -> Result<Value, JsonError> {
        self.position += 1;
        let proto = interp.realm.object_proto.clone();
        let object = interp.new_object(Some(proto));
        let mut sources: Vec<(String, Value, String)> = Vec::new();
        self.skip_whitespace();
        if matches!(self.peek(), Some(b'}')) {
            self.position += 1;
            return Ok(Value::Object(object));
        }
        loop {
            self.skip_whitespace();
            let key = match self.peek() {
                Some(b'"') => self.string()?,
                // A bare identifier as a key, e.g. `{ z2: null }`.
                Some(b'\'') if self.ext => self.string()?,
                Some(byte) if self.ext && is_identifier_start(byte) => self.identifier()?,
                _ => return self.error("expecting property name"),
            };
            self.skip_whitespace();
            if !matches!(self.peek(), Some(b':')) {
                return self.error("expected ':'");
            }
            self.position += 1;
            let value = self.value(interp)?;
            if value.as_object().is_none()
                && let Some(source) = self.source_of(self.last_span)
            {
                sources.push((key.clone(), value.clone(), source));
            }
            object.define_data(&key, value);
            self.skip_whitespace();
            match self.peek() {
                Some(b',') => {
                    self.position += 1;
                    // A trailing comma closes the object in the extended dialect.
                    self.skip_whitespace();
                    if self.ext && matches!(self.peek(), Some(b'}')) {
                        self.position += 1;
                        self.attach_sources(interp, &object, sources);
                        return Ok(Value::Object(object));
                    }
                }
                Some(b'}') => {
                    self.position += 1;
                    self.attach_sources(interp, &object, sources);
                    return Ok(Value::Object(object));
                }
                _ => return self.error("expected ',' or '}'"),
            }
        }
    }
}
