//! The `built-ins/Temporal` failures the test262 pin swap (`3bdf15a6`) brought into view.
//!
//! `docs/test262-status.md` §4.75 records them. Each case here is one of the four fixes:
//! the PlainTime ambiguity check re-decided from the date grammar, the `2^64 - 1` and
//! repeated-designator duration strings refused before they wrap, and the missing-field
//! `TypeError` thrown before any range check in the `from`/`withPlainTime` bag paths.
//!
//! Only a `temporal` build can run these.

#![cfg(feature = "temporal")]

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

/// `ixdtf`'s ambiguity check accepts a day of `00` and a partial YearMonth, so `"1200"`,
/// `"120000"` and `"2020-0101"` were refused as ambiguous when they are times
/// (`TemporalHelpers.ISO.plainTimeStringsUnambiguous`).
#[test]
fn plain_time_ambiguity_is_decided_by_the_date_grammar() {
    let out = run(r#"
const unambiguous = ["1200", "120000", "2020-0101", "0000", "00-00", "000000",
  "0000-00", "1314", "13-14", "1232", "0230", "0631", "2021-13", "202113",
  "1200[UTC]", "2020-0101[u-ca=iso8601]"];
for (const s of unambiguous) {
  print(s, Temporal.PlainTime.from(s).toString());
}
const ambiguous = ["1214", "0229", "1130", "12-14", "12-14[-14:00]", "2021-12",
  "2021-12[-12:00]", "202112", "202112[UTC]", "1214[u-ca=iso8601]"];
for (const s of ambiguous) {
  try { Temporal.PlainTime.from(s); print(s, "NO THROW"); }
  catch (e) { print(s, e.name); }
  print("T" + s, Temporal.PlainTime.from("T" + s).toString());
}
"#);
    assert_eq!(
        out,
        "1200 12:00:00\n\
         120000 12:00:00\n\
         2020-0101 20:20:00\n\
         0000 00:00:00\n\
         00-00 00:00:00\n\
         000000 00:00:00\n\
         0000-00 00:00:00\n\
         1314 13:14:00\n\
         13-14 13:00:00\n\
         1232 12:32:00\n\
         0230 02:30:00\n\
         0631 06:31:00\n\
         2021-13 20:21:00\n\
         202113 20:21:13\n\
         1200[UTC] 12:00:00\n\
         2020-0101[u-ca=iso8601] 20:20:00\n\
         1214 RangeError\n\
         T1214 12:14:00\n\
         0229 RangeError\n\
         T0229 02:29:00\n\
         1130 RangeError\n\
         T1130 11:30:00\n\
         12-14 RangeError\n\
         T12-14 12:00:00\n\
         12-14[-14:00] RangeError\n\
         T12-14[-14:00] 12:00:00\n\
         2021-12 RangeError\n\
         T2021-12 20:21:00\n\
         2021-12[-12:00] RangeError\n\
         T2021-12[-12:00] 20:21:00\n\
         202112 RangeError\n\
         T202112 20:21:12\n\
         202112[UTC] RangeError\n\
         T202112[UTC] 20:21:12\n\
         1214[u-ca=iso8601] RangeError\n\
         T1214[u-ca=iso8601] 12:14:00\n"
    );
}

/// `P18446744073709551615D` used to wrap to `-1` days (a `u64` component cast to `i64`
/// after the sign), and a repeated designator like `P1M2M` was accepted with the second
/// value winning.
#[test]
fn out_of_range_and_repeated_designator_duration_strings_are_refused() {
    let out = run(r#"
for (const s of ["P18446744073709551615Y", "P18446744073709551615M",
  "P18446744073709551615W", "P18446744073709551615D", "PT18446744073709551615H",
  "PT18446744073709551615M", "PT18446744073709551615S", "-P18446744073709551615D",
  "P1M2M", "PT1H2H", "P1M1Y"]) {
  try { Temporal.Duration.from(s); print(s, "NO THROW"); }
  catch (e) { print(s, e.name); }
}
print(Temporal.Duration.from("P00000000000000000000000001D").days);
print(Temporal.Duration.from("P1Y1M1W1DT1H1M1S").toString());
"#);
    assert_eq!(
        out,
        "P18446744073709551615Y RangeError\n\
         P18446744073709551615M RangeError\n\
         P18446744073709551615W RangeError\n\
         P18446744073709551615D RangeError\n\
         PT18446744073709551615H RangeError\n\
         PT18446744073709551615M RangeError\n\
         PT18446744073709551615S RangeError\n\
         -P18446744073709551615D RangeError\n\
         P1M2M RangeError\n\
         PT1H2H RangeError\n\
         P1M1Y RangeError\n\
         1\n\
         P1Y1M1W1DT1H1M1S\n"
    );
}

/// `CalendarResolveFields` asks for the required fields, a `TypeError`, before it looks at
/// their ranges: a missing `month` beside an out-of-range year is a `TypeError`
/// (`calendarresolvefields-error-ordering.js` on `PlainDateTime`/`PlainYearMonth`/
/// `ZonedDateTime`).
#[test]
fn a_missing_required_field_is_a_type_error_before_a_range_error() {
    let out = run(r#"
const cases = [
  () => Temporal.PlainDateTime.from({ year: 1000000000, day: 1 }),
  () => Temporal.PlainYearMonth.from({ year: 1000000000 }),
  () => Temporal.ZonedDateTime.from({ year: 1000000000, day: 1, timeZone: "UTC" }),
  () => Temporal.PlainDateTime.from({ year: 2021, day: 32, hour: 12 }, { overflow: "reject" }),
  () => Temporal.PlainDateTime.from({ year: 2021, monthCode: "M99L", hour: 12 }),
  () => Temporal.PlainYearMonth.from({ monthCode: "M99L" }),
  () => Temporal.PlainDate.from({ year: 1000000000, day: 1 }),
];
for (const f of cases) {
  try { f(); print("NO THROW"); }
  catch (e) { print(e.name); }
}
for (const f of [
  () => Temporal.PlainDateTime.from({ year: 2021, monthCode: "M99L", day: 1, hour: 12 }),
  () => Temporal.PlainDateTime.from({ year: 2021, month: 11, monthCode: "M12", day: 18, hour: 12 }),
  () => Temporal.PlainYearMonth.from({ year: 2021, month: 13 }, { overflow: "reject" }),
]) {
  try { f(); print("NO THROW"); }
  catch (e) { print(e.name); }
}
"#);
    assert_eq!(
        out,
        "TypeError\n\
         TypeError\n\
         TypeError\n\
         TypeError\n\
         TypeError\n\
         TypeError\n\
         TypeError\n\
         RangeError\n\
         RangeError\n\
         RangeError\n"
    );
}
