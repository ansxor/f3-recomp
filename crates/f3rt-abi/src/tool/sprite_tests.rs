use std::collections::HashSet;

use f3rt_machine::Machine;
use f3rt_machine::memory_map::{GRAPHICS_BASE, RAM_BASE, SPRITE_RAM_SIZE};
use f3rt_sprites::config;
use f3rt_sprites::{
    EnhancementStage, SpriteGroupReset, SpriteGroupSlot, SpriteGroupWrite, VideoBackend,
    pack_group_key,
};
use f3rt_video::game::flicker_hold::{FlickerFollow, FlickerHoldConfig};
use f3rt_video::game::{RenderEnhancements, SceneSprite, SpriteGroupsView};
use f3rt_video::{
    DecodedSpriteEntry, Geometry, SpritePresentation, SpriteRamState, decode_sprite_list,
};

const OBJ_A: u32 = RAM_BASE + 0x200;
const OBJ_B: u32 = RAM_BASE + 0x280;
const PC_XY: u32 = 0x300;
const PC_Y: u32 = 0x304;
const PC_CLASS2: u32 = 0x308;
const PC_A4: u32 = 0x30c;
const PC_RESET: u32 = 0x400;
const PC_RESET2: u32 = 0x404;
const PC_TILE: u32 = 0x500;
const SLOT: usize = 4;
const SLOT_ADDRESS: u32 = GRAPHICS_BASE + SLOT as u32 * 16;
const COUNTER: u32 = RAM_BASE + 0x100;
const A3: u8 = 11;
const A4: u8 = 12;

const XY: SpriteGroupWrite = SpriteGroupWrite {
    pc: PC_XY,
    base: A3,
    lane: 3,
    group_class: 1,
    shift: 8,
    x_offset: 0,
    y_offset: 2,
};
const WRITES: [SpriteGroupWrite; 4] = [
    XY,
    SpriteGroupWrite {
        pc: PC_Y,
        lane: 2,
        x_offset: 0xffff,
        ..XY
    },
    SpriteGroupWrite {
        pc: PC_CLASS2,
        group_class: 2,
        x_offset: 0x10,
        y_offset: 0x12,
        ..XY
    },
    SpriteGroupWrite {
        pc: PC_A4,
        base: A4,
        ..XY
    },
];
const RESETS: [SpriteGroupReset; 3] = [
    SpriteGroupReset {
        pc: PC_RESET,
        base: A3,
        offset: 0,
    },
    SpriteGroupReset {
        pc: PC_RESET,
        base: A3,
        offset: 0x10,
    },
    SpriteGroupReset {
        pc: PC_RESET2,
        base: A3,
        offset: 0,
    },
];

fn group_machine() -> Box<Machine> {
    let mut machine = super::test_machine();
    machine.install_sprite_tracker(&WRITES, &RESETS, false);
    machine.cpu.a[3] = OBJ_A;
    machine.cpu.a[4] = OBJ_B;
    machine
}

fn poke16(machine: &mut Machine, pc: u32, address: u32, value: u16) {
    machine.cpu.pc = pc;
    machine.write16(address, value);
}

fn write_position(machine: &mut Machine, pc: u32, x: u16, y: u16) {
    machine.cpu.pc = pc;
    machine.write32(SLOT_ADDRESS + 4, (u32::from(x) << 16) | u32::from(y));
}

fn write_head(machine: &mut Machine, x: u16, y: u16) {
    poke16(machine, PC_TILE, SLOT_ADDRESS, 1);
    write_position(machine, PC_XY, x, y);
}

fn write_root(machine: &mut Machine, address: u32, x: u16, y: u16) {
    poke16(machine, PC_TILE, address, x);
    poke16(machine, PC_TILE, address + 2, y);
}

fn slots(machine: &Machine) -> &[SpriteGroupSlot] {
    machine.sprites.as_ref().unwrap().slots()
}

#[test]
fn table_lookup_resolves_key_and_origin() {
    let mut machine = group_machine();
    write_root(&mut machine, OBJ_A, 0x0100, 0x00f0);
    write_head(&mut machine, 0x0020, 0x0030);

    let groups = slots(&machine);
    assert_eq!(groups.len(), 0x800);
    assert_eq!(
        groups[SLOT],
        SpriteGroupSlot {
            key: pack_group_key(OBJ_A, 1, 0, 0),
            x: 0x0100 << 8,
            y: 0x00f0 << 8,
            pc: PC_XY,
        }
    );
    assert_eq!(groups[SLOT + 1], SpriteGroupSlot::default());

    poke16(&mut machine, PC_TILE, SLOT_ADDRESS + 4, 0x0040);
    assert_eq!(
        slots(&machine)[SLOT],
        SpriteGroupSlot::default(),
        "an unresolved position write clears attribution"
    );
}

#[test]
fn group_keys_distinguish_classes_and_base_addresses() {
    let mut machine = group_machine();
    write_root(&mut machine, OBJ_A, 0x0100, 0x00f0);
    write_root(&mut machine, OBJ_B, 0x0100, 0x00f0);
    write_root(&mut machine, OBJ_A + 0x10, 0x0200, 0x0210);
    write_head(&mut machine, 0x0020, 0x0030);
    let first = slots(&machine)[SLOT];

    write_position(&mut machine, PC_CLASS2, 0x0020, 0x0030);
    let other_class = slots(&machine)[SLOT];
    assert_eq!(other_class.key, pack_group_key(OBJ_A, 2, 0, 0));
    assert_ne!(other_class.key, first.key);
    assert_eq!((other_class.x, other_class.y), (0x0200 << 8, 0x0210 << 8));

    write_position(&mut machine, PC_A4, 0x0020, 0x0030);
    let other_base = slots(&machine)[SLOT];
    assert_eq!(other_base.key, pack_group_key(OBJ_B, 1, 0, 0));
    assert_ne!(other_base.key, first.key);
    assert_eq!((other_base.x, other_base.y), (first.x, first.y));
}

#[test]
fn reset_bumps_generation_and_changes_key() {
    let mut machine = group_machine();
    write_root(&mut machine, OBJ_A, 0x0100, 0x00f0);
    write_head(&mut machine, 0x0020, 0x0030);
    let first = slots(&machine)[SLOT].key;
    assert_ne!(first, 0);

    poke16(&mut machine, PC_TILE, OBJ_A, 0x0101);
    write_head(&mut machine, 0x0020, 0x0030);
    assert_eq!(slots(&machine)[SLOT].key, first);

    poke16(&mut machine, PC_RESET, OBJ_A, 0x0800);
    write_head(&mut machine, 0x0020, 0x0030);
    let reset = slots(&machine)[SLOT];
    assert_eq!(reset.key, pack_group_key(OBJ_A, 1, 1, 0));
    assert_ne!(reset.key, first);
    assert_eq!(reset.x, 0x0800 << 8);
}

#[test]
fn periodic_and_same_frame_resets_keep_the_group_key() {
    let mut machine = group_machine();
    poke16(&mut machine, PC_TILE, OBJ_A + 2, 0x00f0);
    for (frame, pc, x, generation) in [
        (1, PC_RESET, 0x0100, 1),
        (2, PC_RESET, 0x0101, 1),
        (3, PC_TILE, 0x0102, 1),
        (4, PC_RESET, 0x0103, 2),
        (5, PC_TILE, 0x0104, 2),
        (6, PC_RESET, 0x0105, 3),
        (6, PC_RESET2, 0x0106, 3),
    ] {
        machine.frame = frame;
        poke16(&mut machine, pc, OBJ_A, x);
        write_head(&mut machine, 0x0020, 0x0030);
        let slot = slots(&machine)[SLOT];
        assert_eq!(
            slot.key,
            pack_group_key(OBJ_A, 1, generation, 0),
            "frame {frame}, PC {pc:#x}"
        );
        assert_eq!(slot.x, i32::from(x) << 8);
    }
}

#[test]
fn block_members_inherit_the_head_group_from_machine_writes() {
    let mut machine = group_machine();
    write_root(&mut machine, OBJ_A, 0x0040, 0x0050);
    write_head(&mut machine, 0x0040, 0x0050);
    poke16(&mut machine, PC_TILE, SLOT_ADDRESS + 8, 0x0800);
    poke16(&mut machine, PC_TILE, SLOT_ADDRESS + 16, 2);
    poke16(&mut machine, PC_TILE, SLOT_ADDRESS + 24, 0x5400);

    let groups = slots(&machine);
    assert_eq!(groups[SLOT + 1], SpriteGroupSlot::default());
    let geometry = Geometry::from_video(&machine.roms.video);
    let mut decoded = [DecodedSpriteEntry::default(); 3];
    let count = decode_sprite_list(
        &machine.graphics[..SPRITE_RAM_SIZE],
        geometry.first_line() as i32..geometry.end_line() as i32,
        &mut decoded,
        &mut SpriteRamState::default(),
        false,
        Some(&SpritePresentation { groups }),
    );
    assert_eq!(count, 2);
    let head = groups[SLOT];
    assert_ne!(head.key, 0);
    for (entry, tile) in decoded[..count].iter().zip([1, 2]) {
        assert_eq!(entry.tile, tile);
        assert_eq!(
            (entry.group, entry.group_x, entry.group_y, entry.group_pc),
            (head.key, head.x, head.y, head.pc)
        );
    }
}

#[test]
fn replacing_the_tracker_clears_slots_and_keeps_tracking_writes() {
    let mut machine = group_machine();
    write_root(&mut machine, OBJ_A, 0x0100, 0x00f0);
    write_head(&mut machine, 0x0020, 0x0030);
    assert_ne!(slots(&machine)[SLOT].key, 0);

    machine.install_sprite_tracker(&WRITES, &RESETS, false);
    assert_eq!(slots(&machine)[SLOT], SpriteGroupSlot::default());
    write_root(&mut machine, OBJ_A, 0x0120, 0x00d0);
    write_head(&mut machine, 0x0020, 0x0030);
    assert_eq!(slots(&machine)[SLOT].key, pack_group_key(OBJ_A, 1, 0, 0));
    assert_eq!(slots(&machine)[SLOT].x, 0x0120 << 8);

    machine.sprites = None;
    assert!(!machine.sprite_groups_active());
}

#[test]
fn flicker_hold_reads_the_wrapping_game_counter_and_live_root_from_machine_ram() {
    let mut machine = group_machine();
    write_root(&mut machine, OBJ_A + 0x10, 10, 0);
    let mut stages = RenderEnhancements::new(COUNTER);
    stages.push_flicker_hold(FlickerHoldConfig {
        name: "test".into(),
        group_class: 2,
        anchor_class: 1,
        period: 2,
        follow: FlickerFollow::SelfFollow,
    });
    let shadow = SceneSprite {
        x: 20 << 8,
        group: pack_group_key(OBJ_A, 2, 0, 0),
        group_x: 10 << 8,
        ..SceneSprite::default()
    };
    let body = SceneSprite {
        group: pack_group_key(OBJ_A, 1, 0, 0),
        ..SceneSprite::default()
    };
    let mut out = Vec::new();
    let mut present = |machine: &mut Machine, counter, latched: &[SceneSprite]| {
        machine.write16(COUNTER, counter);
        let groups = SpriteGroupsView::new(
            machine.sprites.as_ref().unwrap(),
            &machine.ram[..],
            &machine.roms.main,
        );
        stages.present(latched, Some(groups), false, &mut out);
        (out.len(), out[0].group, out[0].x, out[0].blend_weight)
    };

    assert_eq!(
        present(&mut machine, u16::MAX, &[shadow, body]),
        (2, shadow.group, 20 << 8, 0.5)
    );
    write_root(&mut machine, OBJ_A + 0x10, 12, 0);
    for _ in 0..2 {
        assert_eq!(
            present(&mut machine, 0, &[body]),
            (2, shadow.group, 22 << 8, 0.5)
        );
    }
    assert_eq!(
        present(&mut machine, 1, &[body]),
        (1, body.group, body.x, 1.0)
    );
    assert_eq!(
        stages.report(),
        "flicker hold test: held_frames=2 drops=1 anchor_missing=0\n"
    );
}

#[test]
fn configured_enhancement_names_are_unique() {
    let enhancements = config::game_enhancements();
    let mut names = HashSet::new();
    for entry in enhancements.entries() {
        assert!(
            names.insert(entry.name.as_str()),
            "duplicate enhancement: {}",
            entry.name
        );
    }
}

#[test]
fn configured_enhancement_stages_follow_backend_and_last_override() {
    let mut enhancements = config::game_enhancements();
    let geometry = Geometry::default();
    let stages = |enhancements: &f3rt_sprites::EnhancementSet, backend| {
        enhancements
            .render_plan(
                backend,
                geometry.first_line() as i32,
                geometry.height() as i32,
            )
            .stages
    };
    let cpu = if config::default_set() == "commandw" {
        vec![EnhancementStage::FullDetail {
            visible_y: geometry.first_line() as i32,
            visible_height: geometry.height() as i32,
        }]
    } else {
        Vec::new()
    };
    let mut gpu = cpu.clone();
    gpu.extend(config::flicker_holds().iter().map(|hold| {
        EnhancementStage::FlickerHold(f3rt_sprites::FlickerHoldStage {
            name: hold.name.into(),
            group_class: hold.group_class,
            anchor_class: hold.anchor_class,
            period: hold.period,
            follow: hold.follow,
        })
    }));
    assert_eq!(stages(&enhancements, VideoBackend::Cpu), cpu);
    assert_eq!(stages(&enhancements, VideoBackend::Gpu), gpu);

    for (i, stage) in gpu.iter().enumerate() {
        let name = match stage {
            EnhancementStage::FullDetail { .. } => "full-detail",
            EnhancementStage::FlickerHold(hold) => &hold.name,
        };
        assert!(enhancements.is_enabled(name, VideoBackend::Gpu));
        enhancements
            .override_setting(&format!("{name}=off"))
            .unwrap();
        assert!(!enhancements.is_enabled(name, VideoBackend::Gpu));
        let active = stages(&enhancements, VideoBackend::Gpu);
        assert!(
            active
                .iter()
                .eq(gpu.iter().take(i).chain(gpu.iter().skip(i + 1))),
            "{name}: {active:?}"
        );
        enhancements
            .override_setting(&format!("{name}=on"))
            .unwrap();
        assert!(enhancements.is_enabled(name, VideoBackend::Gpu));
        assert_eq!(stages(&enhancements, VideoBackend::Gpu), gpu);
    }
    assert!(enhancements.override_setting("invalid").is_err());
    assert!(enhancements.override_setting("=on").is_err());
}
