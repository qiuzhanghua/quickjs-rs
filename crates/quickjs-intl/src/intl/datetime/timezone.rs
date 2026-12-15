//! Time zone identifiers — ECMA-402 §11.1.2 steps 29–31.
//!
//! Two kinds of identifier reach `CreateDateTimeFormat`:
//!
//! * **Offset strings** (`"+05:30"`, `"-0800"`), matched against the `UTCOffset` grammar and
//!   then rewritten to the canonical `±HH:MM` form. ICU4X's IANA parser rejects them, so they
//!   never touch it.
//! * **Named zones** (`"America/New_York"`, `"utc"`), resolved through
//!   [`IanaParserExtended`], which answers *three* things: the CLDR identity, the IANA
//!   primary identifier, and the normalized spelling the case-insensitive lookup matched.
//!
//! # Which of the three is reported
//!
//! `resolvedOptions().timeZone` reports the **normalized** identifier, not the primary one.
//! That is not the same choice the newest ECMA-402 draft describes (`[[PrimaryIdentifier]]`),
//! but it is what the suite pins, and it is what engines do: `intl402/DateTimeFormat/
//! timezone-not-canonicalized.js` requires `Asia/Calcutta` to stay `Asia/Calcutta`, and
//! `canonicalize-utc-timezone.js` requires `Etc/UTC`/`Etc/GMT`/`GMT` to stay as written.
//!
//! The primary identifier still matters for *formatting*: `Asia/Calcutta` and `Asia/Kolkata`
//! must print the same zone name (`timezone-not-canonicalized.js` compares the output), and
//! the CLDR identity the parser hands back is shared by both, which is what makes that work.

use std::fmt;

/// A `DateTimeFormat`'s time zone: how to find data for it, and what to report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeZoneSpec {
    /// The identifier `resolvedOptions().timeZone` reports — `"+05:30"` for an offset string,
    /// otherwise the normalized IANA identifier (`"UTC"`, `"Asia/Calcutta"`, `"US/Pacific"`).
    pub id: String,
    /// The IANA *primary* identifier for the same zone (`"Asia/Kolkata"` for `Asia/Calcutta`),
    /// which is what ICU4X's zone-name data is keyed by.
    ///
    /// Two aliases of one zone have to format identically
    /// (`timezone-not-canonicalized.js` compares their output), and the data is only under the
    /// primary name, so this is the string [`Self::icu_id`] hands to ICU4X while [`Self::id`]
    /// keeps the alias the caller wrote.
    pub canonical: String,
    /// A fixed offset in seconds when the identifier was an offset string.
    pub fixed_offset: Option<i32>,
}

impl TimeZoneSpec {
    /// Resolve an identifier, or `None` when it names nothing this build knows.
    ///
    /// Offsets are tried first: `"−05"` with U+2212 MINUS SIGN must be a `RangeError`
    /// (`offset-timezone-no-unicode-minus-sign.js`), and it is only distinguishable from a
    /// named zone by failing the `UTCOffset` grammar.
    #[must_use]
    pub fn resolve(text: &str) -> Option<Self> {
        if let Some(minutes) = parse_offset(text) {
            return Some(Self {
                id: format_offset(minutes),
                canonical: "Etc/Unknown".to_string(),
                fixed_offset: Some(minutes * 60),
            });
        }
        let parsed = icu::time::zone::iana::IanaParserExtended::new().parse(text);
        if parsed.time_zone.is_unknown() {
            return None;
        }
        Some(Self {
            id: parsed.normalized.to_string(),
            canonical: parsed.canonical.to_string(),
            fixed_offset: None,
        })
    }

    /// The `UTC` zone, for the internal calls that need *some* zone (reading a resolved
    /// pattern does not depend on which).
    #[must_use]
    pub fn utc() -> Self {
        Self {
            id: "UTC".to_string(),
            canonical: "Etc/UTC".to_string(),
            fixed_offset: None,
        }
    }

    /// The zone to give ICU4X when formatting. Offset strings have no CLDR identity, so they
    /// format as `Etc/Unknown`, whose names fall back to the localized offset.
    #[must_use]
    pub fn icu_id(&self) -> &str {
        match self.fixed_offset {
            // `+00:00` prints as `GMT`, not `GMT+0`: ICU4X's `Etc/Unknown` fallback spells the
            // zero offset with its sign, while the `GMT` zone of the same name does not
            // (`ZonedDateTime/prototype/toLocaleString/offset-time-zones.js` asserts the
            // output contains `GMT` and no `+`).
            Some(0) => "Etc/GMT",
            Some(_) => "Etc/Unknown",
            None => &self.canonical,
        }
    }
}

/// The system's own zone identifier, for when `timeZone` was not given.
///
/// §11.1.2 step 29 makes this the default. `TZ` is what the engine's `Date` already reads
/// (`src/tzif.rs`), so the two agree by construction rather than by a second mapping table.
///
/// With no `TZ` in the environment the host still has a zone: `/etc/localtime` is a symlink
/// into the database on every system that ships one, and `Date` reads the file it points at.
/// Answering `"UTC"` there instead made `new Date()` and `new Intl.DateTimeFormat()` disagree
/// by the host's offset — which is what `date-time-options.js` trips over, comparing
/// `toLocaleString()` against a formatter's `format()`.
#[must_use]
pub fn system_zone() -> TimeZoneSpec {
    let name = std::env::var("TZ").ok().filter(|name| !name.is_empty());
    if let Some(name) = name
        && let Some(spec) = TimeZoneSpec::resolve(name.trim_start_matches(':'))
    {
        return spec;
    }
    if let Some(spec) = localtime_zone() {
        return spec;
    }
    // Nothing usable anywhere: the host is a plain UTC environment as far as we can tell,
    // and `"UTC"` satisfies `isCanonicalizedStructurallyValidTimeZoneName` in the suite.
    TimeZoneSpec::utc()
}

/// The zone `/etc/localtime` points at, when it is a symlink into the database.
fn localtime_zone() -> Option<TimeZoneSpec> {
    let target = std::fs::read_link("/etc/localtime").ok()?;
    let target = target.to_str()?;
    // `/usr/share/zoneinfo/Asia/Shanghai` → `Asia/Shanghai`; the directory name itself is
    // not fixed across systems, so the marker is what is looked for.
    let (_, name) = target.rsplit_once("zoneinfo/")?;
    TimeZoneSpec::resolve(name)
}

/// `IsTimeZoneOffsetString`: the `UTCOffset` grammar, returning the offset in **minutes**.
///
/// UTCOffset is `("+" / "-") (Hour / Hour ":" MinuteSecond / Hour MinuteSecond)`. Requiring
/// whole hours *or* HH:MM is why `"+3"`, `"+23:0"`, `"+130"`, `"+15:59:00"` and `"+13234"` are
/// all rejected by `constructor-invalid-offset-timezone.js`.
#[must_use]
pub fn parse_offset(text: &str) -> Option<i32> {
    let (sign, rest) = match text.as_bytes().first()? {
        b'+' => (1, &text[1..]),
        b'-' => (-1, &text[1..]),
        _ => return None,
    };
    // The grammar is ASCII, and a `char_indices` scan would accept `"٥"` for `'5'` in a
    // locale whose digits are shaped. Bytes keep it strict.
    if !rest
        .bytes()
        .all(|byte| byte.is_ascii_digit() || byte == b':')
    {
        return None;
    }
    let (hours, minutes) = match rest.len() {
        2 => (rest.parse::<i32>().ok()?, 0),
        4 => (
            rest[..2].parse::<i32>().ok()?,
            rest[2..].parse::<i32>().ok()?,
        ),
        5 if rest.as_bytes()[2] == b':' => (
            rest[..2].parse::<i32>().ok()?,
            rest[3..].parse::<i32>().ok()?,
        ),
        _ => return None,
    };
    // 24 is rejected even as `"+24:00"`: `+24` is past the last real zone and the suite lists
    // it with the invalid spellings.
    if hours > 23 || minutes > 59 {
        return None;
    }
    Some(sign * (hours * 60 + minutes))
}

/// `FormatOffsetTimeZoneIdentifier`: `±HH:MM`.
///
/// A zero offset is `"+00:00"` — `-00:00` normalizes to the same string, because ISO 8601's
/// "unknown local offset" distinction has no meaning for a formatter.
#[must_use]
pub fn format_offset(minutes: i32) -> String {
    let sign = if minutes < 0 { '-' } else { '+' };
    let absolute = minutes.abs();
    format!("{sign}{:02}:{:02}", absolute / 60, absolute % 60)
}

/// The identifiers `Intl.supportedValuesOf("timeZone")` may answer.
///
/// ECMA-402 requires `UTC` to be in the list and the primary identifiers to be in IANA
/// order; ICU4X's iteration is sorted and includes `Etc/UTC` rather than `UTC`, so the one
/// substitution happens here instead of in the binding layer.
#[derive(Debug, Clone, Copy)]
pub struct AvailableZones;

impl AvailableZones {
    /// The list, in order.
    #[must_use]
    pub fn to_vec() -> Vec<String> {
        let parser = icu::time::zone::iana::IanaParserExtended::new();
        let mut zones = Vec::with_capacity(520);
        for entry in parser.iter() {
            // `iter()` yields one entry per CLDR identity with `Etc/UTC` for UTC; ECMA-402
            // spells that one `UTC`.
            zones.push(if entry.canonical == "Etc/UTC" {
                "UTC".to_string()
            } else {
                entry.canonical.to_string()
            });
        }
        // `iter()` is grouped by identity rather than sorted by name, so the spec's
        // "in IANA order" needs an explicit sort. The substitution above can also produce a
        // duplicate when both spellings appear.
        zones.sort();
        zones.dedup();
        // `Etc/GMT` is a spelling of UTC that `CanonicalizeTimeZoneName` folds into `"UTC"`,
        // so a canonicalized list cannot contain it — `timeZones.js` runs the harness's
        // `isCanonicalizedStructurallyValidTimeZoneName` over every entry, and that rejects
        // `Etc/UTC`/`Etc/GMT` explicitly. `UTC` above is the one surviving spelling.
        zones.retain(|zone| zone != "Etc/GMT");
        // The four System V spellings are tzdb **links** (`backward`: `Link America/Chicago
        // CST6CDT`, `EST5EDT`, `MST7MDT`, `PST8PDT`) that CLDR still carries as zones of
        // their own. `Intl.supportedValuesOf("timeZone")` lists primary identifiers, and
        // `ZonedDateTime/prototype/equals/canonical-not-equal.js` walks every pair of them:
        // leaving these in makes `America/Chicago` equal `CST6CDT`, which is true of the
        // *zone* and false of the list.
        zones
            .retain(|zone| !matches!(zone.as_str(), "CST6CDT" | "EST5EDT" | "MST7MDT" | "PST8PDT"));
        zones
    }
}

impl fmt::Display for TimeZoneSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_are_the_tzif_shape() {
        assert_eq!(parse_offset("+05:30"), Some(330));
        assert_eq!(parse_offset("-08:00"), Some(-480));
        assert_eq!(parse_offset("+05"), Some(300));
        assert_eq!(parse_offset("+0500"), Some(300));
        assert_eq!(parse_offset("-00"), Some(0));
        assert_eq!(format_offset(0), "+00:00");
        assert_eq!(format_offset(-480), "-08:00");
        assert_eq!(format_offset(330), "+05:30");
    }

    #[test]
    fn the_invalid_offset_shapes_are_rejected() {
        for text in [
            "+3",
            "+24",
            "+23:0",
            "+130",
            "+13234",
            "+135678",
            "-7",
            "-10.50",
            "-10,50",
            "-24",
            "-014",
            "-210",
            "-2400",
            "-1:10",
            "-21:0",
            "+0:003",
            "+15:59:00",
            "+15:59.50",
            "+15:59,50",
            "+222700",
            "-02:3200",
            "-170100",
            "-22230",
            "\u{2212}0900",
            "\u{2212}10:00",
            "\u{2212}05",
            "Z",
            "05:00",
            "",
        ] {
            assert_eq!(
                parse_offset(text),
                None,
                "{text} should not parse as an offset"
            );
        }
    }

    #[test]
    fn named_zones_report_the_normalized_identifier() {
        for (requested, reported) in [
            ("UTC", "UTC"),
            ("utc", "UTC"),
            ("Etc/UTC", "Etc/UTC"),
            ("Etc/GMT", "Etc/GMT"),
            ("GMT", "GMT"),
            ("Asia/Calcutta", "Asia/Calcutta"),
            ("Asia/Kolkata", "Asia/Kolkata"),
            ("US/Pacific", "US/Pacific"),
            ("america/new_york", "America/New_York"),
        ] {
            let spec = TimeZoneSpec::resolve(requested).expect(requested);
            assert_eq!(spec.id, reported, "{requested}");
        }
    }

    #[test]
    fn unknown_zones_do_not_resolve() {
        for text in ["invalid", "cnsha", "Pacific Time", "Europe/\u{130}stanbul"] {
            assert!(TimeZoneSpec::resolve(text).is_none(), "{text}");
        }
    }

    #[test]
    fn the_available_list_contains_utc_once() {
        let zones = AvailableZones::to_vec();
        assert_eq!(zones.iter().filter(|zone| *zone == "UTC").count(), 1);
        assert!(zones.iter().any(|zone| zone == "America/New_York"));
        assert!(
            zones.windows(2).all(|pair| pair[0] < pair[1]),
            "sorted and deduplicated"
        );
    }
}
