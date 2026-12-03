use crate::memory_map::{COIN_BANK0, COIN_BANK1, IO_BASE};

use super::{InputConfig, fixture, make_machine};

const INPUT_PORT_P1: u32 = IO_BASE + 0x02;
const INPUT_PORT_P2: u32 = IO_BASE + 0x06;
const DIAL_COUNTER_A: u32 = IO_BASE + 0x08;
const DIAL_COUNTER_B: u32 = IO_BASE + 0x0c;

#[test]
fn coin_counter_rising_edge() {
    let mut m = make_machine();
    m.write8(COIN_BANK0, 0x04);
    m.write8(COIN_BANK0, 0x04);
    assert_eq!(
        m.coin_count[0], 1,
        "coin counter counts the rising edge only"
    );
    m.write8(COIN_BANK0, 0x00);
    m.write8(COIN_BANK0, 0x04);
    assert_eq!(m.coin_count[0], 2);
    assert!(
        m.coin_locked[0] && m.coin_locked[1],
        "lockout bits are active low"
    );
}

#[test]
fn start_button_active_low() {
    let mut m = make_machine();
    m.set_input(0, 0x1000, true).expect("port 0");
    assert_eq!(m.read32(IO_BASE) & 0x1000, 0, "active-low start input");
    m.set_input(0, 0x1000, false).expect("port 0");
    assert_eq!(m.read32(IO_BASE) & 0x1000, 0x1000);
    assert!(
        m.set_input(6, 1, true).is_err(),
        "input port index is bounded"
    );
}

#[test]
fn coin_word_round_trip_through_io_lanes() {
    let mut m = make_machine();
    m.write16(COIN_BANK0, 0x0ba6);
    m.write16(COIN_BANK1, 0x0975);
    assert_eq!(m.read16(COIN_BANK0), 0x0ba6);
    assert_eq!(m.read16(COIN_BANK1), 0x0975);
    assert_eq!(m.read32(COIN_BANK0), 0x0ba6_ffff);
    assert_eq!(m.coin_word, [0x0ba6, 0x0975]);
}

#[test]
fn system_byte_lanes_share_coin_and_test_bits() {
    let mut m = make_machine();
    m.system_inputs = 0xfe;
    for lane in [0u32, 1] {
        assert_eq!(m.read8(IO_BASE + lane) & 0xfe, 0xfe);
    }
    m.system_inputs = 0x10; // coin 1 low
    assert_eq!(m.read8(IO_BASE) & 0xfe, 0x10);
    assert_eq!(m.read8(IO_BASE + 1) & 0xfe, 0x10);
}

#[test]
fn dial_counters_start_at_zero_and_expose_big_endian_words() {
    let mut roms = fixture();
    roms.input = InputConfig {
        dial: true,
        six_button: false,
    };
    let mut m = crate::machine::Machine::new(roms).expect("dial fixture");
    assert_eq!(m.read32(DIAL_COUNTER_A), 0xffff_0000);
    assert_eq!(m.read32(DIAL_COUNTER_B), 0xffff_0000);

    m.inputs[2] = 0xffff_e0ff;
    m.inputs[3] = 0xffff_2000;
    assert_eq!(m.read32(DIAL_COUNTER_A), 0xffff_e0ff);
    assert_eq!(m.read32(DIAL_COUNTER_B), 0xffff_2000);
    assert_eq!(m.read8(DIAL_COUNTER_A + 2), 0xe0);
    assert_eq!(m.read8(DIAL_COUNTER_A + 3), 0xff);
    assert_eq!(m.read16(DIAL_COUNTER_B + 2), 0x2000);
    assert_eq!(m.read16(INPUT_PORT_P1), 0xffff);
    assert_eq!(m.read16(INPUT_PORT_P2), 0xffff);

    // Resets preserve the serialized analog counters on the non-dial ports.
    m.reset();
    assert_eq!(m.read32(DIAL_COUNTER_A), 0xffff_e0ff);
}
