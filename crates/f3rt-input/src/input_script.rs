//! Host-only scripted input and main-RAM pokes. Scripts are never part of machine state.

use f3rt_machine::Machine;
use f3rt_machine::memory_map::{RAM_BASE, RAM_PHYSICAL_END};

use crate::input::{LOCAL_CONTROL_COUNT, LOCAL_PLAYER_COUNT, LocalInputWord};

const CONTROL_NAMES: [&str; LOCAL_CONTROL_COUNT] = [
    "up", "down", "left", "right", "b1", "b2", "b3", "start", "coin", "service", "test", "b4",
    "b5", "b6",
];

fn number(text: &str, where_: &str) -> Result<u64, String> {
    let (text, radix) = match text.as_bytes() {
        [b'0', b'x' | b'X', ..] if text.len() > 2 => (&text[2..], 16),
        _ => (text, 10),
    };
    let valid = !text.is_empty() && text.bytes().all(|byte| (byte as char).is_digit(radix));
    match u64::from_str_radix(text, radix) {
        Ok(value) if valid => Ok(value),
        _ => Err(format!("{where_}: expected a number, got '{text}'")),
    }
}

fn controls(text: &str, where_: &str) -> Result<Vec<u32>, String> {
    let mut result = Vec::new();
    if text.is_empty() {
        return Ok(result);
    }
    for name in text.split('+') {
        match CONTROL_NAMES
            .iter()
            .position(|candidate| *candidate == name)
        {
            Some(index) => result.push(index as u32),
            None => {
                return Err(format!(
                    "{where_}: unknown control '{name}' \
                     (up down left right b1 b2 b3 b4 b5 b6 start coin service test)"
                ));
            }
        }
    }
    Ok(result)
}

#[derive(Clone, Debug)]
struct Rule {
    begin: u64,
    end: u64,
    player: usize,
    hold: LocalInputWord,
    mash: bool,
    /// Bytes; 0 = not a poke.
    poke_size: u32,
    poke_address: u32,
    poke_value: u32,
    seed: u64,
    rng: u64,
    /// First frame whose mash step has not run.
    next: u128,
    period: u64,
    keys: Vec<u32>,
    held: LocalInputWord,
}

impl Default for Rule {
    fn default() -> Rule {
        Rule {
            begin: 0,
            end: 0,
            player: 0,
            hold: 0,
            mash: false,
            poke_size: 0,
            poke_address: 0,
            poke_value: 0,
            seed: 1,
            rng: 1,
            next: 0,
            period: 6,
            keys: Vec::new(),
            held: 0,
        }
    }
}

/// Scripted local input (`--inputs FILE`): host-only, deterministic in the emulated frame number.
///
/// One rule per line, `#` comments; frames are 1-based like dumps and the discovery log, ranges
/// inclusive:
///
/// ```text
/// FRAME[-END|+COUNT] [pN] CONTROL[+CONTROL...]
/// FRAME[-END|+COUNT] [pN] mash [seed=N] [period=N] [keys=A+B]
/// FRAME[-END|+COUNT] poke ADDR.b|.w|.l=VALUE
/// ```
#[derive(Clone, Debug, Default)]
pub struct InputScript {
    rules: Vec<Rule>,
}

impl InputScript {
    /// Parses `text`; errors name `source` and the line on malformed input.
    pub fn parse(text: &str, source: &str) -> Result<InputScript, String> {
        let mut script = InputScript::default();
        for (index, raw) in text.split_terminator('\n').enumerate() {
            let line_number = index as u64 + 1;
            let where_ = format!("{source}:{line_number}");
            let content = raw.split('#').next().unwrap_or("");
            let tokens: Vec<&str> = content.split_whitespace().collect();
            if tokens.is_empty() {
                continue;
            }
            let mut rule = Rule::default();
            let frames = tokens[0];
            let split = frames.find(['-', '+']);
            rule.begin = match split {
                Some(split) => number(&frames[..split], &where_)?,
                None => number(frames, &where_)?,
            };
            rule.end = match split {
                None => rule.begin,
                Some(split) if &frames[split..] == "-end" => u64::MAX,
                Some(split) if frames.as_bytes()[split] == b'-' => {
                    number(&frames[split + 1..], &where_)?
                }
                Some(split) => {
                    let count = number(&frames[split + 1..], &where_)?;
                    if count == 0 {
                        return Err(format!("{where_}: +COUNT must be positive"));
                    }
                    rule.begin.wrapping_add(count - 1)
                }
            };
            if rule.begin == 0 || rule.end < rule.begin {
                return Err(format!(
                    "{where_}: frames are 1-based and END must not precede FRAME"
                ));
            }
            let mut next = 1;
            if let Some(token) = tokens.get(next) {
                let bytes = token.as_bytes();
                if bytes.len() == 2 && bytes[0] == b'p' {
                    let digit = bytes[1];
                    if !(b'1'..=b'0' + LOCAL_PLAYER_COUNT as u8).contains(&digit) {
                        return Err(format!(
                            "{where_}: player must be p1..p{LOCAL_PLAYER_COUNT}"
                        ));
                    }
                    rule.player = usize::from(digit - b'1');
                    next += 1;
                }
            }
            let Some(&token) = tokens.get(next) else {
                return Err(format!("{where_}: missing controls, 'mash' or 'poke'"));
            };
            if token == "poke" {
                if next != 1 {
                    return Err(format!("{where_}: poke takes no player"));
                }
                if next + 2 != tokens.len() {
                    return Err(format!("{where_}: expected 'poke ADDR.b|.w|.l=VALUE'"));
                }
                let spec = tokens[next + 1];
                let dot = spec.find('.');
                let equals = spec.find('=');
                if dot.is_none() || equals != dot.map(|dot| dot + 2) {
                    return Err(format!(
                        "{where_}: expected 'poke ADDR.b|.w|.l=VALUE', e.g. poke 0x401f54.w=10"
                    ));
                }
                let dot = dot.expect("checked above");
                let equals = equals.expect("checked above");
                let size = spec.as_bytes()[dot + 1];
                rule.poke_size = match size {
                    b'b' => 1,
                    b'w' => 2,
                    b'l' => 4,
                    _ => 0,
                };
                if rule.poke_size == 0 {
                    return Err(format!("{where_}: poke size must be .b, .w or .l"));
                }
                let address = number(&spec[..dot], &where_)?;
                let value = number(&spec[equals + 1..], &where_)?;
                if address < u64::from(RAM_BASE)
                    || address > u64::from(RAM_PHYSICAL_END - rule.poke_size)
                {
                    return Err(format!(
                        "{where_}: poke address must be main RAM 0x400000..0x41ffff \
                         (a5 globals: f3recomp xref --target a5-0xNNNN reports the absolute address)"
                    ));
                }
                if rule.poke_size < 4 && value >> (8 * rule.poke_size) != 0 {
                    return Err(format!(
                        "{where_}: poke value does not fit .{}",
                        char::from(size)
                    ));
                }
                if value > u32::MAX as u64 {
                    return Err(format!("{where_}: poke value does not fit .l"));
                }
                rule.poke_address = address as u32;
                rule.poke_value = value as u32;
            } else if token == "mash" {
                rule.mash = true;
                rule.keys = (0..7).collect();
                for option in &tokens[next + 1..] {
                    let (key, value) = option
                        .split_once('=')
                        .map_or((*option, ""), |(key, value)| (key, value));
                    if key == "seed" {
                        rule.seed = number(value, &where_)?;
                    } else if key == "period" {
                        rule.period = number(value, &where_)?;
                    } else if key == "keys" {
                        rule.keys = controls(value, &where_)?;
                    } else {
                        return Err(format!(
                            "{where_}: unknown mash option '{option}' \
                             (seed=N period=N keys=A+B)"
                        ));
                    }
                }
                if rule.period == 0 || rule.keys.is_empty() {
                    return Err(format!(
                        "{where_}: mash needs a positive period and at least one key"
                    ));
                }
                rule.rng = rule.seed;
                rule.next = u128::from(rule.begin);
            } else {
                if next + 1 != tokens.len() {
                    return Err(format!("{where_}: join controls with '+', e.g. right+b1"));
                }
                for control in controls(token, &where_)? {
                    rule.hold |= 1u16 << control;
                }
            }
            script.rules.push(rule);
        }
        Ok(script)
    }

    pub fn load(path: &str) -> Result<InputScript, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => InputScript::parse(&text, path),
            Err(_) => Err(format!("Cannot read input script {path}")),
        }
    }

    /// Words for emulated frame `frame` (1-based: `Machine::frame + 1` before `run_frame`).
    ///
    /// Mash state advances with the frame; going backwards replays from the start.
    pub fn words(&mut self, frame: u64) -> [LocalInputWord; LOCAL_PLAYER_COUNT] {
        let mut result = [0; LOCAL_PLAYER_COUNT];
        for rule in &mut self.rules {
            if frame < rule.begin || frame > rule.end {
                continue;
            }
            if !rule.mash {
                result[rule.player] |= rule.hold;
                continue;
            }
            let begin = u128::from(rule.begin);
            let frame = u128::from(frame);
            let period = u128::from(rule.period);
            if frame < rule.next {
                rule.rng = rule.seed;
                rule.held = 0;
                rule.next = begin;
            }
            let mut step = begin + (rule.next - begin).div_ceil(period) * period;
            while step <= frame {
                rule.rng = rule
                    .rng
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let key = rule.keys[((rule.rng >> 33) % rule.keys.len() as u64) as usize];
                if (rule.rng >> 20) & 1 != 0 {
                    rule.held |= 1u16 << key;
                } else {
                    rule.held &= !(1u16 << key);
                }
                step += period;
            }
            rule.next = frame + 1;
            result[rule.player] |= rule.held;
        }
        result
    }

    /// Applies the poke rules active at `frame` to main RAM (call right before `run_frame`).
    pub fn poke(&self, machine: &mut Machine, frame: u64) {
        self.poke_ram(&mut machine.ram.0[..], frame);
    }

    /// Applies the poke rules active at `frame` to the main RAM image.
    pub fn poke_ram(&self, ram: &mut [u8], frame: u64) {
        for rule in &self.rules {
            if rule.poke_size == 0 || frame < rule.begin || frame > rule.end {
                continue;
            }
            let offset = rule.poke_address - RAM_BASE;
            for index in 0..rule.poke_size {
                ram[(offset + index) as usize] =
                    (rule.poke_value >> (8 * (rule.poke_size - 1 - index))) as u8;
            }
        }
    }

    pub fn rules(&self) -> usize {
        self.rules.len()
    }

    pub fn has_pokes(&self) -> bool {
        self.rules.iter().any(|rule| rule.poke_size > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;

    const POKE_WORD_ADDRESS: u32 = RAM_BASE + 0x1f54;
    const POKE_LAST_BYTE_ADDRESS: u32 = RAM_PHYSICAL_END - 1;
    const POKE_LAST_LONG_ADDRESS: u32 = RAM_PHYSICAL_END - 4;

    fn address_text(address: u32) -> String {
        format!("0x{address:06x}")
    }

    #[test]
    fn range_and_mash_timing() {
        let mut script = InputScript::parse(
            "# coin pulse\n700+3 coin\n710-712 p2 right+b1 # comment\n\
             20-end mash seed=5 period=4 keys=left\n",
            "t",
        )
        .expect("script");
        let coin = |script: &mut InputScript, frame: u64| script.words(frame)[0] & 0x100;
        assert!(coin(&mut script, 699) == 0);
        assert!(coin(&mut script, 700) == 0x100);
        assert!(coin(&mut script, 702) == 0x100);
        assert!(coin(&mut script, 703) == 0);
        assert!(script.words(710)[1] == 0x18);
        assert!(script.words(713)[1] == 0);

        let mut forward = Vec::new();
        for frame in 20..120 {
            forward.push(script.words(frame)[0] & !0x100);
        }
        assert!(
            forward.contains(&0x4) && forward.contains(&0),
            "mash presses and releases only its keys"
        );
        assert_eq!(
            script.words(57)[0] & !0x100,
            forward[57 - 20],
            "going back to an earlier frame replays the same mash sequence"
        );
        assert_eq!(script.rules(), 3);
        assert!(!script.has_pokes());
    }

    #[test]
    fn mash_period_uses_the_full_frame_width() {
        for period in [4_294_967_297u64, 4_294_967_296] {
            let text = format!("1-end mash period={period} keys=up");
            let mut script = InputScript::parse(&text, "wide period").unwrap();
            assert_eq!(script.words(1), [1, 0, 0, 0]);
            assert_eq!(script.words(2), [1, 0, 0, 0], "period={period}");
        }
    }

    #[test]
    fn malformed_lines_rejected() {
        let bad_lines = [
            "0 coin\n".to_owned(),
            "10-5 coin\n".to_owned(),
            "5 p5 coin\n".to_owned(),
            "5 jump\n".to_owned(),
            "5 left right\n".to_owned(),
            "5 up+\n".to_owned(),
            "5 mash keys=up+\n".to_owned(),
            "5 mash period=0\n".to_owned(),
            "5 mash speed=3\n".to_owned(),
            "5\n".to_owned(),
            format!("5 poke {}=1\n", address_text(POKE_WORD_ADDRESS)),
            format!("5 poke {}.w=0x10000\n", address_text(POKE_WORD_ADDRESS)),
            format!("5 poke {}.w=1\n", address_text(POKE_LAST_BYTE_ADDRESS)),
            format!("5 poke {}.b=1\n", address_text(0x660000)),
            format!("5 p2 poke {}.b=1\n", address_text(POKE_WORD_ADDRESS)),
        ];
        for bad in bad_lines {
            assert!(
                InputScript::parse(&bad, "t").is_err(),
                "malformed input script line is rejected: {bad:?}"
            );
        }
    }

    #[test]
    fn memory_pokes() {
        let pokes = InputScript::parse(
            &format!(
                "5-6 poke {}.w=0x1234\n7 poke {}.l=4294967295\n",
                address_text(POKE_WORD_ADDRESS),
                address_text(POKE_LAST_LONG_ADDRESS)
            ),
            "t",
        )
        .expect("poke script");
        assert!(pokes.has_pokes());
        let mut machine = fixture::machine();
        pokes.poke(&mut machine, 4);
        assert_eq!(
            machine.read16(POKE_WORD_ADDRESS),
            0,
            "pokes wait for their first frame"
        );
        pokes.poke(&mut machine, 6);
        pokes.poke(&mut machine, 7);
        assert!(
            machine.read16(POKE_WORD_ADDRESS) == 0x1234
                && machine.read32(POKE_LAST_LONG_ADDRESS) == 0xffff_ffff,
            "pokes write big-endian main RAM, hex or decimal, up to the last RAM byte"
        );
    }

    #[test]
    fn load_reports_missing_files() {
        let error = InputScript::load("/nonexistent/f3rt-input-script.txt").unwrap_err();
        assert_eq!(
            error,
            "Cannot read input script /nonexistent/f3rt-input-script.txt"
        );
    }

    #[test]
    fn error_message_names_source_and_line() {
        let error = InputScript::parse("1 coin\n2 jump\n", "file.txt").unwrap_err();
        assert!(error.starts_with("file.txt:2: unknown control 'jump'"));
    }
}
