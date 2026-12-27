//! Effort parsing and normalization utilities.
//! Supports time units (m, h, d, w) with combined expressions (e.g., "1d 2h", "90m")
//! and basic points units (p, pt, pts). Stats and sums keep time and points apart.

#[derive(Debug, Clone, PartialEq)]
pub enum EffortKind {
    TimeHours(f64), // normalized to hours
    Points(f64),
}

impl EffortKind {
    /// The amount as it is saved, such as `2.50h` or `3pt`.
    pub fn canonical(&self) -> String {
        match self {
            EffortKind::TimeHours(hours) => format!("{hours:.2}h"),
            EffortKind::Points(points) => format!("{}pt", trim_float(*points)),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EffortParsed {
    pub kind: EffortKind,
    pub canonical: String, // compact, lowercase; time is expressed in hours with 'h'
}

impl EffortParsed {
    /// Return true if self >= other, comparing only when the kinds match (time vs points).
    /// If kinds differ, returns false.
    pub fn total_cmp_ge(&self, other: &EffortParsed) -> bool {
        match (&self.kind, &other.kind) {
            (EffortKind::TimeHours(a), EffortKind::TimeHours(b)) => a >= b,
            (EffortKind::Points(a), EffortKind::Points(b)) => a >= b,
            _ => false,
        }
    }

    /// Return true if self <= other, comparing only when the kinds match (time vs points).
    /// If kinds differ, returns false.
    pub fn total_cmp_le(&self, other: &EffortParsed) -> bool {
        match (&self.kind, &other.kind) {
            (EffortKind::TimeHours(a), EffortKind::TimeHours(b)) => a <= b,
            (EffortKind::Points(a), EffortKind::Points(b)) => a <= b,
            _ => false,
        }
    }
}

/// What a unit word stands for.
#[derive(Clone, Copy)]
enum Unit {
    Points,
    Minutes,
    /// Hours per unit.
    Hours(f64),
}

/// Every unit word. A word stands before the shorter ones it ends with, so a
/// suffix match finds the whole word.
const UNITS: [(&str, Unit); 23] = [
    ("points", Unit::Points),
    ("point", Unit::Points),
    ("pts", Unit::Points),
    ("pt", Unit::Points),
    ("p", Unit::Points),
    ("minutes", Unit::Minutes),
    ("minute", Unit::Minutes),
    ("mins", Unit::Minutes),
    ("min", Unit::Minutes),
    ("m", Unit::Minutes),
    ("hours", Unit::Hours(1.0)),
    ("hour", Unit::Hours(1.0)),
    ("hrs", Unit::Hours(1.0)),
    ("hr", Unit::Hours(1.0)),
    ("h", Unit::Hours(1.0)),
    ("days", Unit::Hours(8.0)),
    ("day", Unit::Hours(8.0)),
    ("d", Unit::Hours(8.0)),
    ("weeks", Unit::Hours(40.0)),
    ("week", Unit::Hours(40.0)),
    ("wks", Unit::Hours(40.0)),
    ("wk", Unit::Hours(40.0)),
    ("w", Unit::Hours(40.0)),
];

/// The one rule for an amount, whatever its unit: finite and not negative.
/// Rust's `f64` parser also reads `nan` and `inf`, and turns a number too
/// large for it into infinity.
fn checked(amount: f64) -> Result<f64, String> {
    if amount < 0.0 {
        return Err("effort cannot be negative".into());
    }
    if !amount.is_finite() {
        return Err("effort must be a finite number".into());
    }
    Ok(amount)
}

fn amount_of(number: f64, unit: Unit) -> Result<EffortKind, String> {
    Ok(match unit {
        Unit::Points => EffortKind::Points(checked(number)?),
        Unit::Minutes => EffortKind::TimeHours(checked(number / 60.0)?),
        Unit::Hours(hours) => EffortKind::TimeHours(checked(number * hours)?),
    })
}

/// A number with its unit attached (`2h`), or a plain number, which is points.
fn parse_token(token: &str) -> Result<EffortKind, String> {
    for (word, unit) in UNITS {
        if let Some(number) = token.strip_suffix(word) {
            return amount_of(number.parse().map_err(|_| not_a_number(token, "invalid number"))?, unit);
        }
    }
    amount_of(token.parse().map_err(|_| not_a_number(token, "unrecognized effort token"))?, Unit::Points)
}

/// Why a token is no amount: parts written together (`1h30m`), else `reason`.
fn not_a_number(token: &str, reason: &str) -> String {
    let joined = token.starts_with(|first: char| first.is_ascii_digit())
        && token.match_indices(|c: char| c.is_ascii_digit()).any(|(at, _)| UNITS.iter().any(|(word, _)| token[..at].ends_with(word)));
    if joined { "separate the parts with a space, such as 1h 30m".into() } else { reason.into() }
}

/// Parse an effort to save. Supports combined time expressions by summing tokens.
/// Examples: "2h", "1.5d", "90m", "1d 2h", "1 hr 30 min" => TimeHours; "3pt", "5" => Points
pub fn parse_effort(input: &str) -> Result<EffortParsed, String> {
    let parsed = parse_effort_bound(input)?;
    let (EffortKind::TimeHours(amount) | EffortKind::Points(amount)) = parsed.kind;
    if amount > 0.0 && matches!(parsed.canonical.as_str(), "0.00h" | "0.00pt" | "0pt") {
        return Err("the value rounds to 0; the smallest effort is 0.01h or 0.01pt".into());
    }
    Ok(parsed)
}

/// Whether two texts mean the same effort once saved: `2h` and `120m`, `5pt`
/// and `5.0pt`. Hours never equal points, and text that is no effort equals nothing.
pub fn same_effort(a: &str, b: &str) -> bool {
    // Saving rounds to two decimals, so the saved forms are compared.
    let saved = |raw: &str| parse_effort(raw).and_then(|parsed| parse_effort(&parsed.canonical)).ok().map(|parsed| parsed.kind);
    saved(a).is_some_and(|a| saved(b) == Some(a))
}

/// Parse an effort that is only compared with others, such as a filter's
/// `effort_min`: it may be smaller than the two saved decimals can hold.
pub fn parse_effort_bound(input: &str) -> Result<EffortParsed, String> {
    let lower = input.to_lowercase();
    let parts: Vec<&str> = lower.split_whitespace().collect();
    let kind = match parts.as_slice() {
        [] => return Err("empty effort".into()),
        [first, ..] if first.starts_with('+') => return Err("effort takes the full value, such as 2.5h, not an amount to add".into()),
        [token] => parse_token(token)?,
        tokens => sum_tokens(tokens)?,
    };
    let canonical = kind.canonical();
    Ok(EffortParsed { kind, canonical })
}

fn sum_tokens(tokens: &[&str]) -> Result<EffortKind, String> {
    let (mut hours, mut points) = (0.0, 0.0);
    let mut rest = tokens;
    while let [token, tail @ ..] = rest {
        rest = tail;
        // A bare number takes the unit word after it.
        let unit = tail.first().and_then(|next| UNITS.iter().find(|(word, _)| word == next));
        let amount = match (token.parse::<f64>(), unit) {
            (Ok(number), Some((_, unit))) => {
                rest = &tail[1..];
                amount_of(number, *unit)?
            }
            // Only a number on its own is points: `1 2` could mean anything.
            (Ok(_), None) => return Err(format!("'{token}' has no unit, such as h or pt")),
            _ => parse_token(token)?,
        };
        match amount {
            EffortKind::TimeHours(amount) => hours += amount,
            EffortKind::Points(amount) => points += amount,
        }
    }
    if hours > 0.0 && points > 0.0 {
        return Err("cannot mix points with time tokens".into());
    }
    Ok(if points > 0.0 { EffortKind::Points(checked(points)?) } else { EffortKind::TimeHours(checked(hours)?) })
}

/// Add `amount` to a total, capped at the largest finite number: several huge
/// values can add up to infinity, which JSON prints as `null`.
pub fn add_capped(total: &mut f64, amount: f64) {
    *total = (*total + amount).clamp(f64::MIN, f64::MAX);
}

fn trim_float(n: f64) -> String {
    // Render without trailing .0 if integer; otherwise keep up to 2 decimals
    if n.fract().abs() < f64::EPSILON { format!("{:.0}", n.abs()) } else { format!("{n:.2}") }
}
