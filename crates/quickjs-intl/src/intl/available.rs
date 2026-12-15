//! `Intl.supportedValuesOf(key)` — ECMA-402 §8.3.2's `Available*` abstract operations.
//!
//! Each key answers a **sorted, deduplicated** list of the identifiers this build can actually
//! use. Three of the six are tables rather than derived data, and the reason is the same each
//! time: ICU4X keys the underlying data by something other than the identifier ECMA-402 asks
//! for.
//!
//! * **currencies** — the currency provider is keyed by *locale pattern*, not by an enumerable
//!   `CurrencyType` list, so "which codes have data" cannot be iterated. The table is the ISO
//!   4217 set CLDR ships, in upper case, and every entry round-trips through `NumberFormat`'s
//!   `style: "currency"`.
//! * **units** — the unit provider is keyed by measure category, and the *sanctioned simple
//!   unit identifiers* of ECMA-402 Table 1 are exactly the 45 below.
//! * **collations** — CLDR's collation types minus `standard`/`search`, which are `Collator`'s
//!   default and its `usage: "search"`, not values `co` may take.
//!
//! The other three keys read real data: calendars from
//! [`super::datetime::calendar::AVAILABLE_CALENDARS`], numbering systems from
//! [`super::number::digits::SIMPLE_DIGITS`], and time zones from
//! [`super::datetime::timezone::AvailableZones`].

/// Every currency code with data, upper case and sorted.
pub const AVAILABLE_CURRENCIES: [&str; 162] = [
    "AED", "AFN", "ALL", "AMD", "ANG", "AOA", "ARS", "AUD", "AWG", "AZN", "BAM", "BBD", "BDT",
    "BGN", "BHD", "BIF", "BMD", "BND", "BOB", "BRL", "BSD", "BTN", "BWP", "BYN", "BZD", "CAD",
    "CDF", "CHF", "CLP", "CNY", "COP", "CRC", "CUC", "CUP", "CVE", "CZK", "DJF", "DKK", "DOP",
    "DZD", "EGP", "ERN", "ETB", "EUR", "FJD", "FKP", "GBP", "GEL", "GHS", "GIP", "GMD", "GNF",
    "GTQ", "GYD", "HKD", "HNL", "HRK", "HTG", "HUF", "IDR", "ILS", "INR", "IQD", "IRR", "ISK",
    "JMD", "JOD", "JPY", "KES", "KGS", "KHR", "KMF", "KPW", "KRW", "KWD", "KYD", "KZT", "LAK",
    "LBP", "LKR", "LRD", "LSL", "LYD", "MAD", "MDL", "MGA", "MKD", "MMK", "MNT", "MOP", "MRU",
    "MUR", "MVR", "MWK", "MXN", "MYR", "MZN", "NAD", "NGN", "NIO", "NOK", "NPR", "NZD", "OMR",
    "PAB", "PEN", "PGK", "PHP", "PKR", "PLN", "PYG", "QAR", "RON", "RSD", "RUB", "RWF", "SAR",
    "SBD", "SCR", "SDG", "SEK", "SGD", "SHP", "SLE", "SLL", "SOS", "SRD", "SSP", "STN", "SVC",
    "SYP", "SZL", "THB", "TJS", "TMT", "TND", "TOP", "TRY", "TTD", "TWD", "TZS", "UAH", "UGX",
    "USD", "UYU", "UZS", "VES", "VND", "VUV", "WST", "XAF", "XCD", "XCG", "XDR", "XOF", "XPF",
    "XSU", "YER", "ZAR", "ZMW", "ZWG", "ZWL",
];

/// The sanctioned simple unit identifiers, sorted.
pub const AVAILABLE_UNITS: [&str; 45] = [
    "acre",
    "bit",
    "byte",
    "celsius",
    "centimeter",
    "day",
    "degree",
    "fahrenheit",
    "fluid-ounce",
    "foot",
    "gallon",
    "gigabit",
    "gigabyte",
    "gram",
    "hectare",
    "hour",
    "inch",
    "kilobit",
    "kilobyte",
    "kilogram",
    "kilometer",
    "liter",
    "megabit",
    "megabyte",
    "meter",
    "microsecond",
    "mile",
    "mile-scandinavian",
    "milliliter",
    "millimeter",
    "millisecond",
    "minute",
    "month",
    "nanosecond",
    "ounce",
    "percent",
    "petabyte",
    "pound",
    "second",
    "stone",
    "terabit",
    "terabyte",
    "week",
    "yard",
    "year",
];

/// The CLDR collation types a `co` keyword may take, sorted.
///
/// **Not a second table**: it is the same list [`super::collator::AVAILABLE_COLLATION_TYPES`]
/// `has_collation_data` filters with, so `supportedValuesOf("collation")` and what
/// `new Intl.Collator(locale, {collation})` will resolve to cannot disagree. They did until
/// v0.24.1: this list also carried `"dict"`, which the collator side did not know, so
/// `supportedValuesOf` published an identifier the `Collator` accepted nowhere
/// (`supportedValuesOf/collations-accepted-by-Collator.js`).
pub const AVAILABLE_COLLATIONS: [&str; super::collator::AVAILABLE_COLLATION_TYPES.len()] =
    super::collator::AVAILABLE_COLLATION_TYPES;

/// `Intl.supportedValuesOf(key)`, or `None` for a key this build does not know.
///
/// §8.3.2 orders the list with `%Array.prototype.sort%` and requires it to be unique; every
/// branch below is built from a sorted table or sorted explicitly, and the numbering-system
/// branch is the only one that can repeat (`digits` is a lookup table, not a list).
#[must_use]
pub fn supported_values(key: &str) -> Option<Vec<String>> {
    let values: Vec<String> = match key {
        "calendar" => super::datetime::calendar::AVAILABLE_CALENDARS
            .iter()
            .map(|name| (*name).to_string())
            .collect(),
        "collation" => AVAILABLE_COLLATIONS
            .iter()
            .map(|name| (*name).to_string())
            .collect(),
        "currency" => AVAILABLE_CURRENCIES
            .iter()
            .map(|code| (*code).to_string())
            .collect(),
        "numberingSystem" => {
            let mut names: Vec<String> = super::number::digits::SIMPLE_DIGITS
                .iter()
                .map(|(name, _)| (*name).to_string())
                .collect();
            names.sort();
            names.dedup();
            names
        }
        "timeZone" => super::datetime::timezone::AvailableZones::to_vec(),
        "unit" => AVAILABLE_UNITS
            .iter()
            .map(|name| (*name).to_string())
            .collect(),
        _ => return None,
    };
    Some(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_list_is_sorted_and_unique() {
        for key in [
            "calendar",
            "collation",
            "currency",
            "numberingSystem",
            "timeZone",
            "unit",
        ] {
            let values = supported_values(key).expect(key);
            assert!(!values.is_empty(), "{key}");
            let sorted = {
                let mut copy = values.clone();
                copy.sort();
                copy.dedup();
                copy
            };
            assert_eq!(values, sorted, "{key} is sorted and deduplicated");
        }
    }

    #[test]
    fn an_unknown_key_has_no_answer() {
        for key in ["", "hourCycle", "calendars", "CALENDAR", "calendar\0"] {
            assert!(supported_values(key).is_none(), "{key}");
        }
    }
}
