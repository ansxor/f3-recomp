use f3rt_machine::Machine;

/// Active-high `U/D/L/R`, `B1/B2/B3`, start, coin, service, test, then `B4/B5/B6`.
pub type LocalInputWord = u16;

pub const LOCAL_PLAYER_COUNT: usize = 4;
pub const LOCAL_CONTROL_COUNT: usize = 14;
pub const LOCAL_INPUT_MASK: LocalInputWord = 0x3fff;

// Bit positions in `LocalInputWord` (active high). Directions and buttons are contiguous runs.
pub const UP: u32 = 0;
pub const DOWN: u32 = 1;
pub const LEFT: u32 = 2;
pub const RIGHT: u32 = 3;
pub const BUTTON1: u32 = 4;
pub const BUTTON2: u32 = 5;
pub const BUTTON3: u32 = 6;
pub const START: u32 = 7;
pub const COIN: u32 = 8;
pub const SERVICE: u32 = 9;
pub const TEST: u32 = 10;
pub const BUTTON4: u32 = 11;
pub const BUTTON5: u32 = 12;
pub const BUTTON6: u32 = 13;

// `Machine::inputs[i]` is the IO word at 0x4a0000 + 4*i. Its low half holds active-low input lines.
const PORT_BUTTONS_P12: usize = 0;
const PORT_JOYSTICK_P12: usize = 1;
const PORT_DIAL_P1: usize = 2;
const PORT_DIAL_P2: usize = 3;
const PORT_BUTTONS_P34: usize = 4;
const PORT_JOYSTICK_P34: usize = 5;
const PORT_RELEASED: u32 = 0xffff_ffff;

// Line numbers inside `PORT_BUTTONS_P12`, indexed by player.
const FIRST_SERVICE_LINE: u32 = 9;
const SERVICE_LINE_COUNT: usize = 3;
const FIRST_START_LINE: u32 = 12;

// `Machine::system_inputs` (bit 0 is EEPROM data out and never driven here).
const SYSTEM_TEST: u32 = 1;
const SYSTEM_FIRST_COIN: u32 = 4;
const SYSTEM_RELEASED: u8 = 0xff;

/// Each player's directions or buttons occupy one 4-line nibble of a port.
#[derive(Clone, Copy)]
struct Nibble {
    port: usize,
    shift: u32,
}

const fn joystick_nibble(player: usize) -> Nibble {
    Nibble {
        port: if player < 2 {
            PORT_JOYSTICK_P12
        } else {
            PORT_JOYSTICK_P34
        },
        shift: (player as u32 & 1) * 4,
    }
}

const fn button_nibble(player: usize) -> Nibble {
    Nibble {
        port: if player < 2 {
            PORT_BUTTONS_P12
        } else {
            PORT_BUTTONS_P34
        },
        shift: player as u32 * 4,
    }
}

/// Six-button cabinets have no P3/P4, so P1/P2 buttons 4-6 reuse their lines.
fn extra_button_nibble(player: usize) -> Nibble {
    if player == 0 {
        joystick_nibble(2)
    } else {
        button_nibble(2)
    }
}

fn press(inputs: &mut [u32; INPUT_PORT_COUNT], nibble: Nibble, pressed: u32) {
    // Player and port indices are bounded by the public control counts.
    inputs[nibble.port] &= !(pressed << nibble.shift);
}

fn press_system(system_inputs: &mut u8, bit: u32) {
    *system_inputs &= !(1u8 << bit);
}

/// Number of IO words in `Machine::inputs` (`0x4a0000 + 4*i`).
pub const INPUT_PORT_COUNT: usize = 6;

const fn held(word: LocalInputWord, bit: u32) -> bool {
    (word >> bit) & 1 != 0
}

const fn bits(word: LocalInputWord, first: u32, count: u32) -> u32 {
    ((word >> first) as u32) & ((1u32 << count) - 1)
}

// MAME f3_analog_r packing of the 12-bit dial counter: counter bits 0..3 on lines 12..15,
// counter bits 4..11 on lines 0..7, upper half all ones.
const DIAL_COUNTER_MASK: u32 = 0xfff;
// Guest ROR.W #8 yields counter << 4; two counts per frame match its 32-unit joystick step.
// The guest still chooses its own mode.
const DIAL_STEP: u32 = 2;

fn unpack_dial(word: u32) -> u32 {
    ((word >> 12) & 0xf) | ((word & 0xff) << 4)
}

fn pack_dial(counter: u32) -> u32 {
    0xffff_0000 | ((counter & 0xf) << 12) | (counter >> 4)
}

fn turn_dial(word: &mut u32, left: bool, right: bool) {
    if left == right {
        return;
    }
    let counter = unpack_dial(*word);
    *word = pack_dial(
        if right {
            counter.wrapping_add(DIAL_STEP)
        } else {
            counter.wrapping_sub(DIAL_STEP)
        } & DIAL_COUNTER_MASK,
    );
}

/// Applies local input words to the raw IO lines. Dial counters persist across frames.
pub fn apply_inputs(
    inputs: &mut [u32; INPUT_PORT_COUNT],
    system_inputs: &mut u8,
    dial: bool,
    six_button: bool,
    words: &[LocalInputWord; LOCAL_PLAYER_COUNT],
) {
    // Start from all lines released; dial counters persist across frames.
    for (port, input) in inputs.iter_mut().enumerate() {
        let dial_port = port == PORT_DIAL_P1 || port == PORT_DIAL_P2;
        if !(dial && dial_port) {
            *input = PORT_RELEASED;
        }
    }
    *system_inputs = SYSTEM_RELEASED;

    let players = if six_button { 2 } else { LOCAL_PLAYER_COUNT };
    for (player, &word) in words.iter().enumerate().take(players) {
        press(inputs, joystick_nibble(player), bits(word, UP, 4));

        let mut buttons = bits(word, BUTTON1, 3);
        if six_button {
            press(inputs, extra_button_nibble(player), bits(word, BUTTON4, 3));
        } else {
            buttons |= u32::from(held(word, BUTTON4)) << 3;
        }
        press(inputs, button_nibble(player), buttons);

        if held(word, START) {
            press(
                inputs,
                Nibble {
                    port: PORT_BUTTONS_P12,
                    shift: FIRST_START_LINE + player as u32,
                },
                1,
            );
        }
        if player < SERVICE_LINE_COUNT && held(word, SERVICE) {
            press(
                inputs,
                Nibble {
                    port: PORT_BUTTONS_P12,
                    shift: FIRST_SERVICE_LINE + player as u32,
                },
                1,
            );
        }
        if held(word, COIN) {
            press_system(system_inputs, SYSTEM_FIRST_COIN + player as u32);
        }
        if held(word, TEST) {
            press_system(system_inputs, SYSTEM_TEST);
        }

        if dial && player < 2 {
            turn_dial(
                &mut inputs[PORT_DIAL_P1 + player],
                held(word, LEFT),
                held(word, RIGHT),
            );
        }
    }
}

/// Apply once per logical input frame; dial counters live in the machine snapshot.
pub fn apply_local_inputs(machine: &mut Machine, words: &[LocalInputWord; LOCAL_PLAYER_COUNT]) {
    let dial = machine.roms.input.dial;
    let six_button = machine.roms.input.six_button;
    let state = &mut **machine;
    apply_inputs(
        &mut state.inputs,
        &mut state.system_inputs,
        dial,
        six_button,
        words,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;
    use f3rt_machine::cpu_abi::{F3Block, F3Cpu, cpu_ptr, idle_c, register_blocks_c};
    use f3rt_machine::memory_map::{COIN_BANK0, COIN_BANK1, IO_BASE};

    // The fixture ROM has no recompiled code: one native block at its reset PC stands in for the
    // game and idles until the frame ends.
    unsafe extern "C" fn spin(cpu: *mut F3Cpu) {
        unsafe {
            (*cpu).steps += 1;
            idle_c(cpu);
        }
    }
    const SPIN_BLOCK: [F3Block; 1] = [F3Block {
        address: fixture::TEST_RESET_PC,
        execute: Some(spin),
    }];

    const IO_SYSTEM: u32 = IO_BASE;
    const IO_SYSTEM_LANE1: u32 = IO_BASE + 0x01;
    const INPUT_PORT_P1: u32 = IO_BASE + 0x02;
    const INPUT_PORT_P2: u32 = IO_BASE + 0x06;
    const INPUT_PORT_P3: u32 = IO_BASE + 0x12;
    const INPUT_PORT_P4: u32 = IO_BASE + 0x16;
    const DIAL_COUNTER_A: u32 = IO_BASE + 0x08;
    const DIAL_COUNTER_B: u32 = IO_BASE + 0x0c;
    const PORTS: [u32; 4] = [INPUT_PORT_P1, INPUT_PORT_P2, INPUT_PORT_P3, INPUT_PORT_P4];
    const BUTTON_MASKS: [[u16; 4]; 4] = [
        [0x0001, 0x0002, 0x0004, 0x0008],
        [0x0010, 0x0020, 0x0040, 0x0080],
        [0x0100, 0x0200, 0x0400, 0x0800],
        [0x1000, 0x2000, 0x4000, 0x8000],
    ];
    const DIRECTION_MASKS: [[u16; 4]; 4] = [
        [0x0001, 0x0002, 0x0004, 0x0008],
        [0x0010, 0x0020, 0x0040, 0x0080],
        [0x0001, 0x0002, 0x0004, 0x0008],
        [0x0010, 0x0020, 0x0040, 0x0080],
    ];
    const START_MASKS: [u16; 4] = [0x1000, 0x2000, 0x4000, 0x8000];
    const COIN_MASKS: [u8; 4] = [0x10, 0x20, 0x40, 0x80];
    const SERVICE_MASKS: [u16; 4] = [0x200, 0x400, 0x800, 0];

    fn expect(machine: &Machine, low: [u16; 4], system: u8, context: &str) {
        for (port, expected) in PORTS.iter().zip(low) {
            assert_eq!(
                machine.read16(*port),
                expected,
                "{context}: local controls reach only their physical active-low MMIO lines"
            );
        }
        assert_eq!(
            machine.read8(IO_SYSTEM) & 0xfe,
            system,
            "{context}: coins and test reach both system-byte MMIO lanes without pinning EEPROM DO"
        );
        assert_eq!(
            machine.read8(IO_SYSTEM_LANE1) & 0xfe,
            system,
            "{context}: coins and test reach both system-byte MMIO lanes without pinning EEPROM DO"
        );
        assert!(
            machine.read16(COIN_BANK0) == 0x0ba6 && machine.read16(COIN_BANK1) == 0x0975,
            "{context}: applying controls preserves both readable coin-counter banks"
        );
    }

    #[test]
    fn local_controls_active_low_mapping() {
        for six_button in [false, true] {
            let mut roms = fixture::config();
            roms.input.six_button = six_button;
            let mut machine = Machine::new(roms).expect("fixture machine");
            machine.write16(COIN_BANK0, 0x0ba6);
            machine.write16(COIN_BANK1, 0x0975);

            let players = if six_button { 2 } else { LOCAL_PLAYER_COUNT };
            for slot in 0..players {
                for bit in 0..LOCAL_CONTROL_COUNT as u32 {
                    let mut words = [0; LOCAL_PLAYER_COUNT];
                    words[slot] = 1u16 << bit;
                    let mut low = [0xffffu16; 4];
                    let mut system = 0xfeu8;
                    if bit < 4 {
                        low[if slot < 2 { 1 } else { 3 }] &= !DIRECTION_MASKS[slot][bit as usize];
                    } else if bit < 7 {
                        low[if slot < 2 { 0 } else { 2 }] &= !BUTTON_MASKS[slot][bit as usize - 4];
                    } else if bit == 7 {
                        low[0] &= !START_MASKS[slot];
                    } else if bit == 8 {
                        system &= !COIN_MASKS[slot];
                    } else if bit == 9 {
                        low[0] &= !SERVICE_MASKS[slot];
                    } else if bit == 10 {
                        system &= !2u8;
                    } else if six_button {
                        const EXTRA_MASKS: [[u16; 3]; 2] = [[1, 2, 4], [0x100, 0x200, 0x400]];
                        low[if slot == 0 { 3 } else { 2 }] &= !EXTRA_MASKS[slot][bit as usize - 11];
                    } else if bit == 11 {
                        low[if slot < 2 { 0 } else { 2 }] &= !BUTTON_MASKS[slot][3];
                    }
                    apply_local_inputs(&mut machine, &words);
                    expect(&machine, low, system, "single control");
                }
            }
            if six_button {
                apply_local_inputs(&mut machine, &[0, 0, LOCAL_INPUT_MASK, LOCAL_INPUT_MASK]);
                expect(
                    &machine,
                    [0xffff, 0xffff, 0xffff, 0xffff],
                    0xfe,
                    "six-button ignores P3/P4",
                );
                apply_local_inputs(&mut machine, &[LOCAL_INPUT_MASK, LOCAL_INPUT_MASK, 0, 0]);
                expect(
                    &machine,
                    [
                        !(0x0007u16 | 0x0070u16 | 0x1000u16 | 0x2000u16 | 0x0200u16 | 0x0400u16),
                        0xff00,
                        0xf8ff,
                        0xfff8,
                    ],
                    0xfe & !0x32u8,
                    "six-button P1/P2 map buttons 4-6 onto P3/P4 lines",
                );
            }
            apply_local_inputs(&mut machine, &[0; LOCAL_PLAYER_COUNT]);
            expect(
                &machine,
                [0xffff, 0xffff, 0xffff, 0xffff],
                0xfe,
                "neutral input",
            );
        }
    }

    #[test]
    fn dial_nibble_packing_and_direction_cancellation() {
        for _run in 0..2 {
            let mut roms = fixture::config();
            roms.input.dial = true;
            let mut machine = Machine::new(roms).expect("dial fixture");
            let cpu = cpu_ptr(&mut machine);
            // SAFETY: SPIN_BLOCK is a valid table of one native block for this live CPU.
            assert!(unsafe { register_blocks_c(cpu, SPIN_BLOCK.as_ptr(), SPIN_BLOCK.len()) != 0 });

            let expect_dial = |machine: &Machine, first: u32, second: u32| {
                assert!(
                    machine.read32(DIAL_COUNTER_A) == first
                        && machine.read32(DIAL_COUNTER_B) == second,
                    "both twelve-bit dial counters expose big-endian nibble-packed MMIO words: \
                     {:08x}/{:08x}, expected {first:08x}/{second:08x}",
                    machine.read32(DIAL_COUNTER_A),
                    machine.read32(DIAL_COUNTER_B)
                );
            };
            expect_dial(&machine, 0xffff_0000, 0xffff_0000);

            apply_local_inputs(&mut machine, &[4, 8, 0, 0]);
            expect_dial(&machine, 0xffff_e0ff, 0xffff_2000);
            assert!(
                machine.read8(DIAL_COUNTER_A + 2) == 0xe0
                    && machine.read8(DIAL_COUNTER_A + 3) == 0xff
                    && machine.read16(DIAL_COUNTER_B + 2) == 0x2000
                    && machine.read16(INPUT_PORT_P2) == 0xff7b,
                "dial arrows also reach each player's real native joystick bits and byte lanes"
            );

            apply_local_inputs(&mut machine, &[0; LOCAL_PLAYER_COUNT]);
            expect_dial(&machine, 0xffff_e0ff, 0xffff_2000);
            assert_eq!(
                machine.read16(INPUT_PORT_P2),
                0xffff,
                "neutral input releases joystick lines without clearing dial history"
            );

            apply_local_inputs(&mut machine, &[0xc, 0xc, 0, 0]);
            expect_dial(&machine, 0xffff_e0ff, 0xffff_2000);
            assert_eq!(
                machine.read16(INPUT_PORT_P2),
                0xff33,
                "opposite arrows cancel counter motion while preserving native joystick inputs"
            );

            apply_local_inputs(&mut machine, &[8, 4, 0, 0]);
            expect_dial(&machine, 0xffff_0000, 0xffff_0000);
            for _ in 0..8 {
                apply_local_inputs(&mut machine, &[8, 4, 0, 0]);
            }
            expect_dial(&machine, 0xffff_0001, 0xffff_00ff);
            apply_local_inputs(&mut machine, &[0, 0, 4, 8]);
            expect_dial(&machine, 0xffff_0001, 0xffff_00ff);
            machine.reset();
            expect_dial(&machine, 0xffff_0001, 0xffff_00ff);
            apply_local_inputs(&mut machine, &[0; LOCAL_PLAYER_COUNT]);
            expect_dial(&machine, 0xffff_0001, 0xffff_00ff);

            let continuation = [
                [8u16, 0, 0, 0],
                [0, 4, 0, 0],
                [0xc, 8, 0, 0],
                [4, 8, 0, 0],
                [0, 0, 0, 0],
            ];
            let replay = |machine: &mut Machine| -> u32 {
                for words in continuation {
                    apply_local_inputs(machine, &words);
                    assert!(
                        machine.run_frame().expect("dial continuation run_frame"),
                        "dial snapshot continuation executes a logical machine frame"
                    );
                }
                expect_dial(machine, 0xffff_0001, 0xffff_20ff);
                machine.state_crc()
            };
            let mut full = vec![0u8; machine.state_size()];
            machine.save_state(&mut full).expect("save state");
            let expected_crc = replay(&mut machine);
            machine.load_state(&full).expect("load state");
            expect_dial(&machine, 0xffff_0001, 0xffff_00ff);
            assert_eq!(
                replay(&mut machine),
                expected_crc,
                "save states restore dial history and replay identical serialized continuation"
            );
        }
    }

    #[test]
    fn coin_counter_rising_edge() {
        let mut machine = fixture::machine();
        machine.write8(COIN_BANK0, 0x04);
        machine.write8(COIN_BANK0, 0x04);
        assert_eq!(machine.coin_count[0], 1, "coin counter rising-edge only");
    }

    #[test]
    fn start_button_active_low() {
        let mut machine = fixture::machine();
        machine.set_input(0, 0x1000, true).expect("port 0");
        assert_eq!(
            machine.read32(IO_SYSTEM) & 0x1000,
            0,
            "active-low start input"
        );
    }

    #[test]
    fn local_input_mask_covers_every_control_bit() {
        assert_eq!(LOCAL_INPUT_MASK, (1u16 << LOCAL_CONTROL_COUNT) - 1);
        assert_eq!(LOCAL_PLAYER_COUNT, 4);
        assert_eq!(LOCAL_CONTROL_COUNT, 14);
    }

    proptest::proptest! {
        /// `Input.LocalInputActiveLowBitPacking`: a player's button 1..3 always pulls its own line
        /// low and leaves every other line released.
        #[test]
        fn local_input_active_low_bit_packing(slot in 0usize..4, button in 0usize..3) {
            thread_local! {
                static MACHINE: std::cell::RefCell<Option<Machine>> = const { std::cell::RefCell::new(None) };
            }
            MACHINE.with(|cell| {
                let mut borrowed = cell.borrow_mut();
                let machine = borrowed.get_or_insert_with(fixture::machine);
                let mut words = [0; LOCAL_PLAYER_COUNT];
                words[slot] = 1u16 << (BUTTON1 + button as u32);
                apply_local_inputs(machine, &words);
                let port = PORTS[if slot < 2 { 0 } else { 2 }];
                let expected = BUTTON_MASKS[slot][button];
                proptest::prop_assert_eq!(machine.read16(port) & expected, 0);
                for (other_slot, masks) in BUTTON_MASKS.iter().enumerate() {
                    if other_slot == slot {
                        continue;
                    }
                    let other_port = PORTS[if other_slot < 2 { 0 } else { 2 }];
                    proptest::prop_assert_eq!(
                        machine.read16(other_port) & masks[button],
                        masks[button],
                        "other players' button lines stay released"
                    );
                }
                Ok(())
            })?;
        }
    }
}
