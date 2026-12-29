//! `Function.prototype` and the `Function` constructor.
//!
//! `Function.prototype` is itself callable and returns `undefined`, which is what
//! makes `Object.getPrototypeOf(f)(…)` harmless. `new Function(args, body)` needs to
//! compile source at run time, so it goes back through the parser and compiler.

use crate::builtins::{arg, define_method};
use crate::interp::{Interp, JsResult, Signal};
use crate::object::{JsObject, Property};
use crate::value::Value;
use js_gc::Gc;

/// Install `Function` and its prototype methods.
pub fn install(interp: &mut Interp<'_>, function_proto: &Gc<JsObject>) {
    // `%Function.prototype%` is itself a function, so it has the two own data properties
    // every function gets. They are load-bearing rather than decorative: `delete f.length`
    // succeeds (the property is configurable) and then the read falls through to these,
    // which is why `eval.length` is `0` after a successful delete instead of `undefined`.
    // Their attributes are the function ones — not writable, not enumerable, configurable.
    function_proto.define("length", Property::name_or_length(Value::Int(0)));
    function_proto.define("name", Property::name_or_length(interp.string("")));
    define_method(function_proto, "call", 1, call, interp);
    define_method(function_proto, "apply", 2, apply, interp);
    define_method(function_proto, "bind", 1, bind, interp);
    define_method(function_proto, "toString", 0, to_string, interp);
    // §20.2.3.6: `Function.prototype[Symbol.hasInstance]` is the one place
    // `OrdinaryHasInstance` is exposed as a function, so a subclass can reach the default
    // behaviour (`super[Symbol.hasInstance](x)`) while still being able to override it.
    //
    // It was missing outright, which cost 10 test262 cases and made
    // `Function.prototype[Symbol.hasInstance]` a `TypeError: undefined is not a function`.
    // `instanceof` itself worked, because `instance_of_operator` falls back to the walk —
    // so the gap only showed up in the tests that name the method.
    let has_instance = interp.new_native("[Symbol.hasInstance]", 1, symbol_has_instance);
    let key = interp
        .realm
        .well_known_key(crate::interp::WellKnown::HasInstance);
    // §20.2.3.6: all three attributes are **false** — the only method on
    // `Function.prototype` that is not writable, and not configurable either. Checked
    // against the reference rather than derived: the reflex for a method is "writable and
    // configurable", and `prop-desc.js` contradicts it.
    function_proto.define_key(
        &key,
        Property {
            value: Some(Value::Object(has_instance)),
            ..Property::default()
        },
    );
    // `%ThrowTypeError%`: the single frozen accessor pair behind `caller`, `arguments` and
    // every other "this property may not be accessed" hole in the language. The spec makes
    // it one shared object with an identity requirement, so it is created once here and
    // reused for both properties — `Object.getOwnPropertyDescriptor(Function.prototype,
    // "caller").get === Object.getOwnPropertyDescriptor(Function.prototype,
    // "arguments").get` holds in the reference.
    //
    // Why it lives on `Function.prototype` rather than on bound functions: a bound
    // function inherits it, and `BoundFunction_restricted-properties` asserts that
    // `bound.hasOwnProperty("caller")` is **false** while `"caller" in bound` is true. An
    // own pair on each bound function (the first thing I wrote) passes the four throwing
    // assertions and fails that one. Ordinary functions do not reach this pair at all —
    // their own `[[Get]]` answers `undefined` for these names — so `function f(){}; f.caller`
    // stays `undefined` while `f.bind(null).caller` throws.
    // §10.2.4: one `%ThrowTypeError%` per realm, with `length`/`name`/`prototype` all
    // frozen and no extensibility. `Object.isFrozen` is the observable half — a plain
    // `new_native` leaves `length` and `name` *configurable* and the object extensible,
    // and `ThrowTypeError/{length,name,frozen,extensible}.js` check exactly that.
    //
    // Stored on the realm because a strict `arguments` object's `callee` accessor is the
    // documented way to reach it, and it has to be the *same* object.
    let thrower = interp.new_native("", 0, throw_type_error);
    for name in ["length", "name"] {
        let value = thrower
            .own_property(name)
            .and_then(|property| property.value)
            .unwrap_or(Value::Undefined);
        thrower.define(name, Property::frozen(value));
    }
    thrower.set_extensible(false);
    interp.realm.throw_type_error = Some(thrower.clone());
    for name in ["caller", "arguments"] {
        function_proto.define(
            name,
            Property {
                getter: Some(Value::Object(thrower.clone())),
                setter: Some(Value::Object(thrower.clone())),
                enumerable: false,
                configurable: true,
                ..Property::default()
            },
        );
    }
    // Where the function was written. The reference exposes these as accessors on
    // `Function.prototype` reading the function's own bytecode debug info, which is why
    // `eval("\n  function f(){}; f").lineNumber` is `2` — the declaration's line, not
    // the eval call's. Test scripts use them to check that positions are reported
    // rather than approximated.
    //
    // The three getters are separate functions rather than one function told which
    // field to read: a native getter runs without a frame of its own, so it cannot
    // recognise itself the way a constructor reads its `_class`.
    for (name, getter) in [
        ("fileName", file_name as crate::object::NativeFn),
        ("lineNumber", line_number),
        ("columnNumber", column_number),
    ] {
        let getter = interp.new_native(name, 0, getter);
        // Not enumerable: these are the reference's own extension on
        // `Function.prototype`, and an enumerable one is inherited by *every* function,
        // so `for (k in Boolean)` listed `fileName`/`lineNumber`/`columnNumber`. That is
        // observable enough to break `for…in` over a function.
        function_proto.define(
            name,
            Property::accessor_with(Some(Value::Object(getter)), None, false),
        );
    }

    // `new_native_ctor`, not `new_native_constructor`: `new` must **not** pre-build the
    // instance here, because that reads `new.target.prototype` before the arguments are
    // parsed. §20.2.1.1 parses the parameter and body text first, and only step 7 reads
    // the prototype — so `Reflect.construct(Function, ["@error"], newTarget)` with a
    // throwing `prototype` getter on `newTarget` has to report the `SyntaxError` without
    // ever running that getter (`staging/sm/Function/create-function-parse-before-getprototype`).
    let constructor = interp.new_native_ctor("Function", 1, constructor);
    constructor.define(
        "prototype",
        Property::with_attributes(Value::Object(function_proto.clone()), false, false),
    );
    function_proto.define(
        "constructor",
        Property::with_attributes(Value::Object(constructor.clone()), true, false),
    );
    let global = interp.realm.global.clone();
    global.define(
        "Function",
        Property::with_attributes(Value::Object(constructor.clone()), true, false),
    );
}

/// `new Function(p1, p2, …, body)`.
///
/// The source is compiled at run time, which is what `eval` does too — the only
/// difference is the scope the result closes over. Parameters here are local to the
/// new function and the body sees only globals, which is why the compiled script is a
/// plain top-level function.
fn constructor(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    // `ToString` per argument, and it is **observable**: `Function({toString(){...}},
    // "a2", body)` has to run that `toString`, and `Value::to_js_string` is the total
    // version that answers `"[object Object]"` without it — which then failed to parse as
    // a parameter list (`S15.3.4.4_A6_T3`, `…_T4` and the two `apply` twins).
    // §20.2.1.1 steps 3–5: **every parameter** is `ToString`-ed first, in order, and only
    // then the body. The order is observable: `new Function({toString(){throw 1}}, body)`
    // reports the parameter's `1`, not the body's value
    // (`S15.3.2.1_A3_T1` and `…_T3`).
    let params: Vec<String> = args
        .iter()
        .take(args.len().saturating_sub(1))
        .map(|value| interp.to_js_string(value))
        .collect::<JsResult<Vec<String>>>()?;
    let body = match args.last() {
        Some(value) => interp.to_js_string(value)?,
        None => String::new(),
    };
    let params = params.join(",");
    // The newline before `)` is not cosmetic: §20.2.1.1 wraps the parameter text in
    // `function anonymous(…\n) {…}` precisely because a parameter string may end in a
    // `//` comment, which would otherwise swallow the closing paren
    // (`Function.js` passes exactly that).
    let source = format!("(function({params}\n) {{\n{body}\n}})");
    let program = js_parse::parse_script_fallible(&source).map_err(|fail| match fail {
        js_parse::ParseFail::Syntax(error) => {
            Signal::Throw(interp.make_error("SyntaxError", &error.message.clone()))
        }
        js_parse::ParseFail::OutOfMemory => interp.out_of_memory(),
    })?;
    let compiled = js_compile::compile_script_fallible(&program).map_err(|fail| match fail {
        js_parse::ParseFail::Syntax(error) => {
            Signal::Throw(interp.make_error("SyntaxError", &error.message))
        }
        js_parse::ParseFail::OutOfMemory => interp.out_of_memory(),
    })?;
    // The script's own last expression is the function literal, so running it yields
    // the closure. That reuses the whole compile-and-run path instead of duplicating
    // the constant-pool plumbing here.
    let function = interp.run_function_source(compiled)?;
    // The reference names a dynamically created function `anonymous`; without this the
    // compiled expression has no name and `f.name` reads `undefined`.
    if let Value::Object(object) = &function {
        // §20.2.1.1 step 7: `GetPrototypeFromConstructor(NewTarget, "%Function.prototype%")`
        // — the created function's prototype comes from `new.target`, which is what makes
        // `class Subclass extends Function {}; new Subclass()` a `Subclass` and a `Function`
        // at once (`subclass-builtins/subclass-Function`). The compiled literal is built
        // with `%Function.prototype%`, so only a construct with some *other* target has
        // anything to change; leaving it alone kept the plain prototype and failed
        // `sub instanceof Subclass`.
        if matches!(interp.current_new_target(), Value::Object(_)) {
            let proto = interp.ctor_prototype(interp.realm.function_proto.clone())?;
            object.set_proto(Some(proto));
        }
        // `{ writable: false, enumerable: false, configurable: true }` — the shape every
        // function's `name` has, so `verifyConfigurable(Function(), 'name')` passes
        // (`instance-name`). `with_attributes(value, false, false)` ties `configurable` to
        // `writable` and made it non-configurable.
        object.define(
            "name",
            Property::name_or_length(interp.box_alloc(interp.try_string("anonymous"))?),
        );
        // §20.2.1.1 step 27: the text `toString` must report is **synthesised**, not the
        // source we compiled. The parameters and body are joined with a newline before `)`
        // and around the body, which is what `Function.js` compares against verbatim —
        // comments included, because they are part of the strings the caller passed.
        let text = dynamic_source_text("function", &params, &body);
        interp.internal_set(
            object,
            "_source_text",
            interp.box_alloc(interp.try_string(text))?,
        );
    }
    Ok(function)
}

fn call(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let new_this = arg(args, 0);
    let rest = interp.try_clone_slice(&args[1.min(args.len())..])?;
    interp.call_value(this, new_this, rest)
}

fn apply(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let new_this = arg(args, 0);
    // `CreateListFromArrayLike`, which is the same algorithm `Reflect.apply` and spread use —
    // so this goes through the shared helper rather than re-deriving it. The inline copy
    // that used to live here read `length` with `Value::to_number`, which answers `NaN` for
    // an object instead of running `ToPrimitive`: `f.apply(null, {length: {valueOf(){…}}})`
    // called `f` with no arguments at all (staging/sm/Function/15.3.4.3-01.js step 5).
    let rest = interp.array_like_to_args(&arg(args, 1))?;
    interp.call_value(this, new_this, rest)
}

/// `Function.prototype.bind`.
///
/// The result is a callable that carries its target, `this` and leading arguments.
/// Those are stored in a dedicated [`Callable`] variant because a native trampoline
/// cannot capture them, and putting them on the object as properties would make them
/// visible to a script.
fn bind(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    // §20.2.3.2 step 2: `IsCallable(Target)` or `TypeError`. There was no check here at
    // all, so `Function.prototype.bind.call({})` answered a bound function and 17 cases in
    // `Function/prototype/bind` failed on `Expected a TypeError`. The natural mistake is to
    // assume the receiver must be a function because the method lives on
    // `Function.prototype` — but the method is reachable through `.call`, and the spec asks.
    //
    // `is_callable` rather than a prototype test: a proxy over a function is callable, and a
    // revoked one still is (`is_callable` is the same predicate `@@hasInstance` uses).
    if !matches!(&this, Value::Object(object) if object.is_callable()) {
        return Err(interp.type_error("not a function"));
    }
    let bound_this = arg(args, 0);
    let leading: Vec<Value> = args.iter().skip(1).cloned().collect();
    let bound = interp.new_bound(this.clone(), bound_this, leading.clone())?;
    // `bind` shortens `length` by the number of bound arguments and renames the
    // function, both observable on the result.
    //
    // Three details, each with cases behind it:
    //
    // * **Own** `length`, not `Get`. §20.2.3.2 reads `Get(Target, "length")`, but the
    //   reference answers 0 for a function whose `length` is only inherited
    //   (`Object.setPrototypeOf(bar, {length: 42}); delete bar.length;
    //   Function.prototype.bind.call(bar, null, 1).length === 0`) — so what it actually
    //   reads is the own property. I briefly "fixed" this to `Get` and broke
    //   `instance-length-default-value`; the own read is the conforming one here.
    //   "Own" means `[[GetOwnProperty]]`, not the raw table: a *proxy* target answers from
    //   its `getOwnPropertyDescriptor` trap, so `Function.prototype.bind.call(proxy)` with
    //   a descriptor saying `{value: 3}` binds a function of length 3
    //   (`staging/sm/Function/bound-length-and-name`).
    // * Only a **Number** contributes: step 6 is `if Type(targetLen) is not Number, let L be
    //   +0𝔽`. A string `"15"` is not a Number, so the bound length is 0 rather than 15 —
    //   `ToNumber` here answered 15.
    // * The subtraction happens **before** the integer truncation, not after. A `length` of
    //   `3.66` bound with one argument is `2`, not `3`.
    // * `+∞` survives: NaN maps to 0 and infinities stay, which is why a `Symbol` `length`
    //   answers `0` rather than throwing, and why an infinite `length` answers `Infinity`
    //   instead of `i32::MAX`.
    let length = match this.as_object() {
        Some(object) => self_own_length(interp, object)?,
        None => None,
    };
    let length = match length {
        Some(Value::Int(number)) => number as f64,
        Some(Value::Float(number)) => number,
        _ => 0.0,
    };
    let remaining = (length - leading.len() as f64).max(0.0);
    let remaining = if remaining.is_nan() {
        0.0
    } else {
        remaining.trunc()
    };
    bound.define("length", Property::name_or_length(Value::Float(remaining)));
    // `SetFunctionName(F, "bound " + name)`. Unlike `length` above, this one **is** a
    // `Get`: `instance-name-error` installs a throwing getter for `name` and expects the
    // exception to escape `bind`, which only happens if the read goes through `[[Get]]`.
    // (The asymmetry is real, not an oversight — the reference reads own `length` but
    // `Get`s `name`.) When the target has no string `name`, the prefix is still applied, so
    // the result is `"bound "` with a trailing space rather than `""`.
    let name = interp.get_property(this.as_object().expect("callable"), "name")?;
    let name = match name {
        Some(Value::String(text)) => text.to_source_text().into_owned(),
        _ => String::new(),
    };
    let text = format!("bound {name}");
    bound.define(
        "name",
        Property::name_or_length(interp.box_alloc(interp.try_string(text))?),
    );
    Ok(Value::Object(bound))
}

/// `[[GetOwnProperty]](target, "length")`'s value, for `bind`.
///
/// Goes through the *internal* `[[GetOwnProperty]]` rather than the property table, because
/// a proxy target answers from its `getOwnPropertyDescriptor` trap — the raw table of a
/// proxy is empty by design. Answers `None` when the property is absent or is an accessor;
/// the caller maps that to `+0`.
fn self_own_length(interp: &mut Interp<'_>, target: &Gc<JsObject>) -> JsResult<Option<Value>> {
    Ok(interp
        .object_get_own_property(target, &crate::object::PropertyKey::from("length"))?
        .filter(|property| !property.is_accessor())
        .and_then(|property| property.value))
}

/// `%ThrowTypeError%`: unconditionally throws, for every restricted property.
fn throw_type_error(interp: &mut Interp<'_>, _this: Value, _args: &[Value]) -> JsResult<Value> {
    Err(interp.type_error("'caller', 'callee', and 'arguments' properties may not be accessed"))
}

/// `Function.prototype[Symbol.hasInstance](V)` — `OrdinaryHasInstance(this, V)`.
///
/// **A non-callable `this` answers `false`, it does not throw.** My first version returned a
/// `TypeError` on the reasoning that this is "the method" and step 2 must refuse; the
/// reference answers `Function.prototype[Symbol.hasInstance].call({})` with `false`, and
/// `this-val-not-callable.js` asserts exactly that. Worth the note because the tempting
/// reading (§10.3.1 having an `IsCallable` branch) is only about `instanceof` itself, which
/// never reaches here with a non-callable.
fn symbol_has_instance(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    if !matches!(&this, Value::Object(object) if object.is_callable()) {
        return Ok(Value::Bool(false));
    }
    let answer = interp.ordinary_instance_of(&arg(args, 0), &this)?;
    Ok(Value::Bool(answer))
}

fn to_string(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    // §20.2.3.5 step 1-2: a non-callable receiver is a `TypeError`, not a string. Read
    // off the object, not by re-deriving callability from `this` being a function object:
    // a proxy over a function is callable too, and a *revoked* one still is.
    if !matches!(&this, Value::Object(object) if object.is_callable()) {
        return Err(interp.type_error("Function.prototype.toString called on a non-callable"));
    }
    // §20.2.3.5 only demands that the text *have the syntax of* a `NativeFunction`, i.e.
    // `function IdentifierName_opt ( ) { [native code] }`. That rules out reusing `name`
    // verbatim for a bound function: its `name` is `"bound " + target.name`, two
    // identifiers with a space between them, so `function bound unbound()` is not a
    // `NativeFunction` at all. The reference does print that; `nativeFunctionMatcher.js`
    // in test262's harness rejects it, and `staging/sm/Function/function-bind.js` asserts
    // a bound function's text conforms. Omit the name there — the V8 spelling — which is
    // legal because the identifier is optional.
    let name = if this
        .as_object()
        .is_some_and(|object| object.is_bound_function())
    {
        String::new()
    } else {
        this.as_object()
            .and_then(|object| object.own_property("name"))
            .and_then(|property| property.value)
            .map(|value| value.to_js_string())
            .unwrap_or_default()
    };
    // §20.2.3.5: a function compiled from script answers with its *original* text. Only
    // a native, bound or host function has no source behind it, and those are exactly
    // the ones the spec lets answer the `[native code]` form.
    if let Some(text) = source_text(interp, &this)? {
        return interp.box_alloc(interp.try_string(text));
    }
    interp.box_alloc(interp.try_string(format!("function {name}() {{\n    [native code]\n}}")))
}

/// The original source text of a script function, if it was compiled from source.
fn source_text(interp: &mut Interp<'_>, this: &Value) -> JsResult<Option<String>> {
    let Some(object) = this.as_object() else {
        return Ok(None);
    };
    // A dynamically created function carries its synthesised text in an **internal
    // slot** — not a property, so `Object.getOwnPropertyNames` cannot see it — and
    // that text is what `toString` must answer, not the slice we compiled.
    if let Some(Value::String(text)) = interp.internal_get(object, "_source_text") {
        let bytes = text.try_wtf8().map_err(|_| interp.out_of_memory())?;
        let Some(source) = bytes.as_str() else {
            return Ok(None);
        };
        let mut out = String::new();
        out.try_reserve(source.len())
            .map_err(|_| interp.out_of_memory())?;
        out.push_str(source);
        return Ok(Some(out));
    }
    let result = object.with(
        |data| -> Result<Option<String>, crate::value::StringAllocError> {
            match &data.kind {
                crate::object::ObjectKind::Function(crate::object::Callable::Bytecode(
                    function,
                )) => {
                    // A builtin written in JavaScript (`Array.fromAsync`, the async
                    // iterator helpers) is still a *builtin*: §20.2.3.5 gives those the
                    // `[native code]` form whatever language the algorithm happens to be
                    // written in, and `built-in-function-object.js` checks every intrinsic.
                    if function.code.code.filename.as_deref() == Some("<builtin>") {
                        return Ok(None);
                    }
                    let Some(source) = &function.code.code.source else {
                        return Ok(None);
                    };
                    let mut out = String::new();
                    out.try_reserve(source.len())
                        .map_err(|_| crate::value::StringAllocError::OutOfMemory)?;
                    out.push_str(source);
                    Ok(Some(out))
                }
                _ => Ok(None),
            }
        },
    );
    result.map_err(|_| interp.out_of_memory())
}

/// The declaration position of a function object: file, line and column.
///
/// `None` for a native function or a bound function, which have no source behind them;
/// the reference answers `undefined` for those rather than guessing.
fn declaration_position(this: &Value) -> Option<(Option<String>, u32, u32)> {
    this.as_object().and_then(|object| {
        object.with(|data| match &data.kind {
            crate::object::ObjectKind::Function(crate::object::Callable::Bytecode(function)) => {
                Some((
                    function.code.code.filename.clone(),
                    function.code.code.line,
                    function.code.code.column,
                ))
            }
            _ => None,
        })
    })
}

/// `Function.prototype.fileName`.
fn file_name(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    Ok(match declaration_position(&this) {
        Some((Some(name), _, _)) => interp.box_alloc(interp.try_string(name))?,
        _ => Value::Undefined,
    })
}

/// `Function.prototype.lineNumber`.
fn line_number(_interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    Ok(match declaration_position(&this) {
        Some((_, line, _)) => Value::Int(line as i32),
        None => Value::Undefined,
    })
}

/// `Function.prototype.columnNumber`.
fn column_number(_interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    Ok(match declaration_position(&this) {
        Some((_, _, column)) => Value::Int(column as i32),
        None => Value::Undefined,
    })
}

/// The text `Function.prototype.toString` reports for a dynamically created function.
///
/// §20.2.1.1's `CreateDynamicFunction` builds it by concatenation, so the shape is fixed:
/// `prefix + " anonymous(" + parameters + "\n) {\n" + body + "\n}"`. Comments and odd
/// whitespace inside the caller's strings survive because this is a plain join rather
/// than a re-print of the parsed form (`Function.js` and the three async/generator
/// siblings compare it verbatim).
pub(crate) fn dynamic_source_text(prefix: &str, params: &str, body: &str) -> String {
    format!("{prefix} anonymous({params}\n) {{\n{body}\n}}")
}
