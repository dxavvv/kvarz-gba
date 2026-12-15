//! Skrypt wciskania klawiszy do testów automatycznych: `120+10=start,200+5=a+b`
//! znaczy „od klatki 120 przez 10 klatek trzymaj Start, od 200 przez 5 klatek A i B”.

use gba_core::gba::key;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub from: u32,
    pub len: u32,
    pub keys: u16,
}

pub fn key_by_name(name: &str) -> Option<u16> {
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "a" => key::A,
        "b" => key::B,
        "l" => key::L,
        "r" => key::R,
        "start" => key::START,
        "select" => key::SELECT,
        "up" => key::UP,
        "down" => key::DOWN,
        "left" => key::LEFT,
        "right" => key::RIGHT,
        _ => return None,
    })
}

pub fn parse(text: &str) -> Result<Vec<Step>, String> {
    let mut steps = Vec::new();
    for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (when, keys) = part
            .split_once('=')
            .ok_or_else(|| format!("brak '=' w „{part}”"))?;
        let (from, len) = match when.split_once('+') {
            Some((f, l)) => (f, l),
            None => (when, "1"),
        };
        let from = from
            .trim()
            .parse()
            .map_err(|_| format!("bad frame number in \"{part}\""))?;
        let len = len
            .trim()
            .parse()
            .map_err(|_| format!("bad duration in \"{part}\""))?;
        let mut mask = 0;
        for name in keys.split('+') {
            mask |= key_by_name(name).ok_or_else(|| format!("nieznany klawisz „{name}”"))?;
        }
        steps.push(Step {
            from,
            len,
            keys: mask,
        });
    }
    Ok(steps)
}

/// Maska klawiszy trzymanych w danej klatce.
pub fn keys_at(steps: &[Step], frame: u32) -> u16 {
    steps
        .iter()
        .filter(|s| frame >= s.from && frame < s.from + s.len)
        .fold(0, |acc, s| acc | s.keys)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_parses_and_selects_keys_by_frame() {
        let steps = parse("120+10=start, 200+5=a+b,300=left").unwrap();
        assert_eq!(steps.len(), 3);
        assert_eq!(keys_at(&steps, 119), 0);
        assert_eq!(keys_at(&steps, 120), key::START);
        assert_eq!(keys_at(&steps, 129), key::START);
        assert_eq!(keys_at(&steps, 130), 0);
        assert_eq!(keys_at(&steps, 202), key::A | key::B);
        assert_eq!(keys_at(&steps, 300), key::LEFT);
        assert_eq!(keys_at(&steps, 301), 0);
    }

    #[test]
    fn bad_scripts_are_reported() {
        assert!(parse("12=banan").is_err());
        assert!(parse("x+1=a").is_err());
        assert!(parse("12 a").is_err());
        assert!(parse("").unwrap().is_empty());
    }
}
