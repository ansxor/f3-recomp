use crate::memory_map::{CONTROL_BASE, GRAPHICS_BASE, PALETTE_BASE, RAM_BASE, SHARED_BASE};

use super::make_machine;

const CPU_AT: usize = 0;
const CLOCKS_AT: usize = 135;
const RAM_AT: usize = CLOCKS_AT + 117;
const PALETTE_AT: usize = RAM_AT + 0x20000;
const GRAPHICS_AT: usize = PALETTE_AT + 0x8000;
const CONTROL_AT: usize = GRAPHICS_AT + 0x40000;
const SHARED_AT: usize = CONTROL_AT + 0x20;
const PIXELS_AT: usize = SHARED_AT + 0x800;
const EEPROM_AT: usize = PIXELS_AT + 4 * (320 * 232);
const AUDIO_AT: usize = EEPROM_AT + 149;
const TOTAL: usize = AUDIO_AT + 32;

#[test]
fn state_size_is_pinned() {
    let m = make_machine();
    assert_eq!(m.state_size(), TOTAL);
    assert_eq!(TOTAL, 725_457);
}

fn filled_machine() -> super::Machine {
    let mut m = make_machine();
    for (index, byte) in m.ram.iter_mut().enumerate() {
        *byte = (index as u8).wrapping_mul(13).wrapping_add(7);
    }
    for (index, byte) in m.palette.iter_mut().enumerate() {
        *byte = index as u8;
    }
    for (index, byte) in m.graphics.iter_mut().enumerate() {
        *byte = (index as u8) ^ 0x5a;
    }
    for (index, byte) in m.control.iter_mut().enumerate() {
        *byte = 0xa0 | index as u8;
    }
    for (index, byte) in m.shared.iter_mut().enumerate() {
        *byte = (index as u8).wrapping_mul(3);
    }
    m.write32(RAM_BASE + 0x100, 0xdead_beef);
    m.write32(PALETTE_BASE + 0x10, 0x1234_5678);
    m.write32(GRAPHICS_BASE + 0x200, 0x0bad_f00d);
    m.write8(CONTROL_BASE, 0x5a);
    m.write8(SHARED_BASE + 0x7ff, 0xc3);
    m.set_input(0, 0x1000, true).expect("port 0");
    m.write8(crate::memory_map::COIN_BANK0, 0x04);
    m.timer_control = 0xabcd;
    m.cpu.d[0] = 0x1111_2222;
    m.cpu.sr = 0x2715;
    m
}

#[test]
fn save_load_round_trip() {
    let mut m = filled_machine();
    let mut saved = vec![0u8; m.state_size()];
    m.save_state(&mut saved).expect("save");
    let crc = m.state_crc();
    assert_eq!(crc, m.state_crc(), "state_crc is deterministic");

    m.write32(RAM_BASE + 0x100, 0);
    m.write32(PALETTE_BASE + 0x10, 0);
    m.write32(GRAPHICS_BASE + 0x200, 0);
    m.write8(CONTROL_BASE, 0);
    m.write8(SHARED_BASE + 0x7ff, 0);
    m.cpu.d[0] = 0;
    m.cpu.sr = 0;
    m.set_input(0, 0x1000, false).expect("port 0");
    m.coin_count = [0; 4];
    m.timer_control = 0;

    m.load_state(&saved).expect("load");
    assert_eq!(m.read32(RAM_BASE + 0x100), 0xdead_beef);
    assert_eq!(m.read32(PALETTE_BASE + 0x10), 0x1234_5678);
    assert_eq!(m.read32(GRAPHICS_BASE + 0x200), 0x0bad_f00d);
    assert_eq!(m.control[0], 0x5a);
    assert_eq!(m.read8(CONTROL_BASE), 0xff);
    assert_eq!(m.read8(SHARED_BASE + 0x7ff), 0xc3);
    assert_eq!(m.cpu.d[0], 0x1111_2222);
    assert_eq!(m.cpu.sr, 0x2715);
    assert_eq!(m.coin_count[0], 1);
    assert_eq!(m.timer_control, 0xabcd);
    assert_eq!(m.state_crc(), crc, "save/load round trip is byte exact");

    let mut again = vec![0u8; m.state_size()];
    m.save_state(&mut again).expect("save");
    assert_eq!(again, saved);
}

#[test]
fn state_layout_sections_are_in_order() {
    let mut m = filled_machine();
    let mut saved = vec![0u8; m.state_size()];
    m.save_state(&mut saved).expect("save");

    assert_eq!(
        &saved[CPU_AT + 64..CPU_AT + 68],
        &0x0000_0100u32.to_le_bytes()
    );
    assert_eq!(&saved[CPU_AT + 100..CPU_AT + 102], &0x2715u16.to_le_bytes());
    assert_eq!(&saved[RAM_AT..RAM_AT + 4], &m.ram[0..4]);
    assert_eq!(&saved[PALETTE_AT..PALETTE_AT + 4], &m.palette[0..4]);
    assert_eq!(&saved[GRAPHICS_AT..GRAPHICS_AT + 4], &m.graphics[0..4]);
    assert_eq!(&saved[CONTROL_AT..CONTROL_AT + 2], &m.control[0..2]);
    assert_eq!(&saved[SHARED_AT..SHARED_AT + 4], &m.shared[0..4]);
    assert_eq!(
        &saved[PIXELS_AT..PIXELS_AT + 4],
        &m.native_pixels()[0].to_le_bytes()
    );
    assert_eq!(&saved[EEPROM_AT..EEPROM_AT + 128], &[0xffu8; 128]);
}

#[test]
fn snapshot_size_mismatch_is_rejected() {
    let mut m = make_machine();
    let expected = m.state_size();
    assert!(m.load_state(&vec![0u8; expected - 1]).is_err());
    assert!(m.load_state(&vec![0u8; expected + 1]).is_err());
    let mut wrong = vec![0u8; expected - 1];
    assert!(m.save_state(&mut wrong).is_err());
}

#[test]
fn invalid_canonical_snapshots_are_rejected() {
    let mut m = make_machine();
    let expected = m.state_size();
    let mut saved = vec![0u8; expected];
    m.save_state(&mut saved).expect("save");

    let mut bad_stopped = saved.clone();
    bad_stopped[CPU_AT + 102] = 2;
    assert!(m.load_state(&bad_stopped).is_err());

    let mut bad_halted = saved.clone();
    bad_halted[CPU_AT + 103] = 2;
    assert!(m.load_state(&bad_halted).is_err());

    let mut bad_cc_op = saved.clone();
    bad_cc_op[CPU_AT + 116] = 5;
    assert!(m.load_state(&bad_cc_op).is_err());

    let mut bad_cc_width = saved.clone();
    bad_cc_width[CPU_AT + 116] = 1;
    bad_cc_width[CPU_AT + 117] = 3;
    assert!(m.load_state(&bad_cc_width).is_err());

    let mut bad_eeprom = saved.clone();
    bad_eeprom[EEPROM_AT + 128] = 9; // canonical mode <= 4
    assert!(m.load_state(&bad_eeprom).is_err());

    let mut bad_audio = saved.clone();
    bad_audio[AUDIO_AT + f3rt_audio::snapshot::HELD_AT] = 2;
    assert_eq!(
        m.load_state(&bad_audio).unwrap_err(),
        "Invalid audio snapshot"
    );

    // A valid snapshot still loads after the rejected ones.
    m.load_state(&saved).expect("valid snapshot loads");
}

#[test]
fn game_video_snapshot_restores_scanout() {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(check_game_video_snapshot)
        .unwrap()
        .join()
        .unwrap();
}

fn check_game_video_snapshot() {
    let mut m = make_machine();
    let mut video = f3rt_video::game::GameVideo::new(&m.roms.video, None);
    let mut pixels = vec![0; 320 * 232];
    pixels[0] = 0xff12_3456;
    video.set_native_pixels(&pixels);
    assert_eq!(video.state_size(), 367_379);
    m.game_video = Some(video);
    let mut saved = vec![0; TOTAL + 367_379];
    m.save_state(&mut saved).unwrap();
    assert_eq!(
        &saved[PIXELS_AT..PIXELS_AT + 4],
        &0xff12_3456u32.to_le_bytes()
    );
    m.next_event();
    assert_ne!(m.native_pixels()[0], 0xff12_3456);
    m.load_state(&saved).unwrap();
    assert_eq!(m.native_pixels()[0], 0xff12_3456);
    let mut restored = vec![0; saved.len()];
    m.save_state(&mut restored).unwrap();
    assert_eq!(restored, saved);
}

#[test]
fn state_crc_tracks_content() {
    let mut m = make_machine();
    let baseline = m.state_crc();
    assert_ne!(baseline, 0);
    m.ram[0] ^= 1;
    assert_ne!(m.state_crc(), baseline);
    m.ram[0] ^= 1;
    assert_eq!(m.state_crc(), baseline);
}

#[test]
fn rejected_load_state_is_atomic_for_eeprom_audio_and_video() {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(check_rejected_load_state_is_atomic)
        .unwrap()
        .join()
        .unwrap();
}

fn check_rejected_load_state_is_atomic() {
    let mut m = make_machine();
    let video_cfg = m.roms.video;
    m.install_game_video(video_cfg, None);

    // Save baseline snapshot `saved` while at frame 0.
    let mut saved = vec![0u8; m.state_size()];
    m.save_state(&mut saved).expect("baseline save");

    // Mutate live state substantially so any partial write during rejected load would show up.
    m.cpu.d[0] = 0x1122_3344;
    m.cpu.pc = 0x0001_2340;
    m.frame = 77;
    m.ram[0..4].copy_from_slice(&[0xaa, 0xbb, 0xcc, 0xdd]);
    m.palette[0..4].copy_from_slice(&[0x00, 0x12, 0x34, 0x56]);
    m.next_event();
    let live_crc = m.state_crc();
    let mut live_before = vec![0u8; m.state_size()];
    m.save_state(&mut live_before).expect("live save");

    let video_at = TOTAL;
    // 1. Corrupt EEPROM mode (> 4).
    let mut bad_eeprom = saved.clone();
    bad_eeprom[EEPROM_AT + 128] = 9;
    // 2. Corrupt audio snapshot (held flag > 1).
    let mut bad_audio = saved.clone();
    bad_audio[AUDIO_AT + f3rt_audio::snapshot::HELD_AT] = 2;
    // 3. Corrupt video snapshot (trail count > MAX_TRAIL_SPRITES or invalid boolean in video state).
    let mut bad_video = saved.clone();
    // First 4 bytes of GameVideo state are the trail length (u32 LE); u32::MAX is invalid.
    bad_video[video_at..video_at + 4].copy_from_slice(&u32::MAX.to_le_bytes());

    for (label, corrupt) in [
        ("eeprom", bad_eeprom),
        ("audio", bad_audio),
        ("video", bad_video),
    ] {
        assert!(
            m.load_state(&corrupt).is_err(),
            "corrupt {label} snapshot must be rejected"
        );
        // Verify BEFORE any recovery reload that live state was completely untouched.
        assert_eq!(m.cpu.d[0], 0x1122_3344, "{label}: cpu.d[0] mutated");
        assert_eq!(m.cpu.pc, 0x0001_2340, "{label}: cpu.pc mutated");
        assert_eq!(m.frame, 78, "{label}: frame mutated");
        assert_eq!(m.state_crc(), live_crc, "{label}: state_crc mutated");
        let mut live_after = vec![0u8; m.state_size()];
        m.save_state(&mut live_after).expect("post-reject save");
        assert_eq!(live_after, live_before, "{label}: full snapshot mutated");
    }
}
