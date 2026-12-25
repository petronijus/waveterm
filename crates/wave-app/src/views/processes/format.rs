//! Numbers as the process list shows them, about four characters each.

const KIB: f64 = 1024.0;
/// What wavesrv says when a value cannot be known, for another user's process.
const UNKNOWN: f64 = -1.0;

fn number(n: f64) -> String {
    match n {
        n if n < 10.0 => format!("{n:.2}"),
        n if n < 100.0 => format!("{n:.1}"),
        n => format!("{:>4}", n.floor()),
    }
}

pub fn memory(bytes: f64) -> String {
    if bytes == UNKNOWN {
        return "-".into();
    }
    let units = ["B", "K", "M"];
    let (mut value, mut unit) = (bytes, "G");
    for smaller in units {
        if value < KIB {
            unit = smaller;
            break;
        }
        value /= KIB;
    }
    format!("{}{unit}", number(value))
}

pub fn cpu(percent: f64) -> String {
    match percent {
        UNKNOWN => "   -".into(),
        0.0 => " 0.0%".into(),
        p if p < 0.005 => "~0.0%".into(),
        p if p < 10.0 => format!("{p:.2}%"),
        p if p < 100.0 => format!("{p:.1}%"),
        p if p < 1000.0 => format!(" {}%", p.floor()),
        p => format!("{}%", p.floor()),
    }
}

pub fn threads(count: i64) -> String {
    match count {
        -1 => "-".into(),
        count if count >= 1 => count.to_string(),
        _ => String::new(),
    }
}

pub fn load(values: [f64; 3]) -> String {
    values.map(number).join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_has_a_unit_and_about_four_characters() {
        let cases = [
            (-1.0, "-"),
            (0.0, "0.00B"),
            (512.0, " 512B"),
            (1024.0, "1.00K"),
            (15.5 * KIB * KIB, "15.5M"),
            (123.9 * KIB * KIB, " 123M"),
            (32.0 * KIB * KIB * KIB, "32.0G"),
            (2048.0 * KIB * KIB * KIB, "2048G"),
        ];
        for (bytes, text) in cases {
            assert_eq!(memory(bytes), text, "{bytes}");
        }
    }

    #[test]
    fn a_little_work_is_not_none() {
        let cases = [
            (-1.0, "   -"),
            (0.0, " 0.0%"),
            (0.001, "~0.0%"),
            (0.5, "0.50%"),
            (42.123, "42.1%"),
            (250.9, " 250%"),
            (1600.0, "1600%"),
        ];
        for (percent, text) in cases {
            assert_eq!(cpu(percent), text, "{percent}");
        }
    }

    #[test]
    fn threads_and_load() {
        assert_eq!([threads(-1), threads(0), threads(12)], ["-", "", "12"]);
        assert_eq!(load([1.0, 12.34, 123.0]), "1.00 12.3  123");
    }
}
