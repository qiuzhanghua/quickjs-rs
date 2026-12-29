//! The intl402 failures the test262 pin swap (`3bdf15a6`) brought into view.
//!
//! `docs/test262-status.md` §4.74 records them. Each case here is one of the five fixes:
//! the cached `[[BoundFormat]]` on `NumberFormat`/`DateTimeFormat`, the `[u-ca=islamic]`
//! annotation refused on the IXDTF string paths, `ZonedDateTime.prototype.equals` comparing
//! the four split legacy zones by name, and the exact-decimal `ToIntlMathematicalValue`
//! path `PluralRules` and `NumberFormat` now share with BigInt and string inputs.
//!
//! Only builds with both features can run these: without `temporal` there is no
//! `ZonedDateTime`, and without `intl` no formatter to answer.

#![cfg(all(feature = "intl", feature = "temporal"))]

use quickjs::{Context, Runtime};

fn run(source: &str) -> String {
    let rt = Runtime::new();
    let mut ctx = Context::new(&rt);
    ctx.set_experimental(true);
    match ctx.eval(source) {
        Ok(_) => ctx.output().to_string(),
        Err(error) => panic!(
            "{source:?} failed: {error}\noutput so far: {}",
            ctx.output()
        ),
    }
}

/// `get format` stores the bound function in `[[BoundFormat]]`: the same instance answers
/// the same function object twice, two instances do not, and a legacy chained receiver
/// still reaches the slot behind `%Intl%.[[FallbackSymbol]]`.
#[test]
fn format_getter_caches_the_bound_function_on_the_instance() {
    let out = run(r#"
var nf = new Intl.NumberFormat("en");
var dtf = new Intl.DateTimeFormat("en", { timeZone: "UTC" });
print(nf.format === nf.format, dtf.format === dtf.format);
print(nf.format === new Intl.NumberFormat("en").format);
print(dtf.format === new Intl.DateTimeFormat("en", { timeZone: "UTC" }).format);
// The first read builds it, so a valueOf on the receiver is not consulted again.
var calls = 0;
var receiver = { valueOf: function() { calls++; return 1; } };
print(nf.format(receiver));
print(calls);
"#);
    assert_eq!(out, "true true\nfalse\nfalse\n1\n1\n");
}

/// `[u-ca=islamic]` is an Intl fallback alias: the property-bag path already refused it,
/// and every IXDTF string parser has to as well, while the canonical spellings still parse.
#[test]
fn islamic_calendar_annotation_is_refused_on_string_paths() {
    let out = run(r#"
var cases = [
  function() { return Temporal.PlainDate.from("1500-01-01[u-ca=islamic]"); },
  function() { return Temporal.PlainDateTime.from("1500-01-01T00:00[u-ca=islamic]"); },
  function() { return Temporal.PlainTime.from("00:00[u-ca=islamic]"); },
  function() { return Temporal.PlainYearMonth.from("1500-01[u-ca=islamic]"); },
  function() { return Temporal.PlainMonthDay.from("01-01[u-ca=islamic]"); },
  function() { return Temporal.Instant.from("2020-01-01T00:00:00Z[u-ca=islamic]"); },
  function() { return Temporal.ZonedDateTime.from("2020-01-01T00:00:00Z[UTC][u-ca=islamic]"); },
  function() { return Temporal.PlainDate.from("1500-01-01[u-ca=ISLAMIC]"); }
];
print(cases.map(function(fn) {
  try { fn(); return "accepted"; } catch (e) { return e.name; }
}).join(","));
print(Temporal.PlainDate.from("1500-01-01[u-ca=islamic-civil]").calendarId);
print(Temporal.PlainDate.from("1500-01-01[u-ca=gregory]").calendarId);
"#);
    assert_eq!(
        out,
        "RangeError,RangeError,RangeError,RangeError,RangeError,RangeError,RangeError,RangeError\n\
         islamic-civil\n\
         gregory\n"
    );
}

/// The four US backward-compatibility names are separate zones in newer tzdata even though
/// the identifier table still links them: `equals` compares them by name, and the shared
/// instant's offset still has to agree everywhere else.
#[test]
fn equals_compares_split_legacy_zones_by_name() {
    let out = run(r#"
function zdt(iso, zone) { return Temporal.ZonedDateTime.from(iso + "[" + zone + "]"); }
var a = zdt("1968-01-15T00:00:00-05:00", "EST5EDT");
var b = zdt("1968-01-15T00:00:00-05:00", "EST5EDT");
var c = zdt("1968-01-15T00:00:00-05:00", "America/New_York");
var d = zdt("1968-01-15T00:00:00-05:00", "est5edt");
print(a.equals(b), a.equals(d), a.equals(c));
print(a.since(c).hours, a.until(c).hours);
// The same zone under a different name is still one zone.
print(zdt("2020-01-01T00:00:00Z", "UTC").equals(zdt("2020-01-01T00:00:00Z", "Etc/UTC")));
"#);
    assert_eq!(out, "true true false\n0 0\ntrue\n");
}

/// `PluralRules` takes a BigInt or a string through `ToIntlMathematicalValue` exactly, and
/// `NumberFormat.format` keeps every digit of a long decimal string instead of rounding it
/// through `f64` first.
#[test]
fn plural_rules_and_number_format_keep_exact_decimal_values() {
    let out = run(r#"
var pr = new Intl.PluralRules("en");
print(pr.select(1n), pr.select(2n), pr.select("1.0000000000000001"));
print(pr.selectRange(1n, 2n));
var nf = new Intl.NumberFormat("en", { maximumFractionDigits: 20 });
print(nf.format("1.0000000000000001"));
print(nf.format(123456789012345678901234567890n));
print(nf.format("1e100000"));
print(nf.format("1e-100000"));
"#);
    assert_eq!(
        out,
        "one other one\nother\n1.0000000000000001\n\
         123,456,789,012,345,678,901,234,567,890\n∞\n0\n"
    );
}

/// A String argument reaches `PluralRules` with its exact decimal digits, so a rounding
/// mode sees the string's last digit where the `Number` spelling already lost it
/// (`select/string-rounding-mode.js`).
#[test]
fn plural_rules_rounds_a_string_by_its_exact_digits() {
    let out = run(r#"
var ceil = new Intl.PluralRules("en", { roundingMode: "ceil", maximumFractionDigits: 0 });
var floor = new Intl.PluralRules("en", { roundingMode: "floor", maximumFractionDigits: 0 });
print(ceil.select(1.0000000000000001), ceil.select(1), ceil.select("1.0000000000000001"), ceil.select(2));
print(floor.select(0.99999999999999999), floor.select("0.99999999999999999"));
"#);
    assert_eq!(out, "one one other other\none other\n");
}
