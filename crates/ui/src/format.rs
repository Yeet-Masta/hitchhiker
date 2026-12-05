//! Number and time formatting as the site printed them.

/// `3725.0` -> `"1:02:05"`, `65.0` -> `"1:05"`.
pub fn timestamp(seconds: f64) -> String {
    let total = if seconds.is_finite() {
        seconds.max(0.0) as u64
    } else {
        0
    };
    let (h, m, s) = (total / 3600, total / 60 % 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// `23530717` -> `"23,530,717"`.
pub fn count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps() {
        assert_eq!(timestamp(0.0), "0:00");
        assert_eq!(timestamp(65.9), "1:05");
        assert_eq!(timestamp(3725.0), "1:02:05");
        assert_eq!(timestamp(f64::NAN), "0:00");
        assert_eq!(timestamp(-3.0), "0:00");
    }

    #[test]
    fn counts() {
        assert_eq!(count(0), "0");
        assert_eq!(count(999), "999");
        assert_eq!(count(1000), "1,000");
        assert_eq!(count(23_530_717), "23,530,717");
    }
}
