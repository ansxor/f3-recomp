use std::collections::BTreeSet;

use f3rt_machine::Machine;
use f3rt_machine::memory_map::{GRAPHICS_BASE, SPRITE_BANK_STRIDE, SPRITE_RAM_SIZE};
use f3rt_video::SpriteRamState;
use serde_json::{Value, json};

use super::Args;

pub(super) const SPRITE_WALK_BUDGET: u32 = 0x400;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SpriteWalkEntry {
    pub slot: u32,
    pub bank: u32,
    pub words: [u16; 8],
    pub tile: u32,
    pub color: u8,
    pub control: u8,
    pub raw_x: i32,
    pub raw_y: i32,
    pub x: i32,
    pub y: i32,
    pub scale_x: i32,
    pub scale_y: i32,
    pub flip_x: bool,
    pub flip_y: bool,
    pub command: bool,
    pub jump: i32,
    pub list_end: bool,
    pub culled: bool,
    pub drawn: bool,
}

pub(super) struct SpriteWalkResult {
    pub entries: Vec<SpriteWalkEntry>,
    pub end_state: SpriteRamState,
    pub visited: u32,
    pub drawn: u32,
    pub culled: u32,
    pub jumps: u32,
    pub commands: u32,
    pub end_slot: i32,
}

#[derive(Clone, Copy)]
struct Axis {
    block_scale: i32,
    pos: i32,
    block_pos: i32,
    global: i16,
    subglobal: i16,
}

impl Default for Axis {
    fn default() -> Self {
        Self {
            block_scale: 1 << 8,
            pos: 0,
            block_pos: 0,
            global: 0,
            subglobal: 0,
        }
    }
}

impl Axis {
    fn update(&mut self, scroll: u8, posw: u16, multi: bool, block_ctrl: u8, new_zoom: u8) {
        let mut new_pos: i16 = if (posw & 0x800) != 0 {
            (posw | 0xf000) as i16
        } else {
            (posw & 0x0fff) as i16
        };
        if scroll & 0x01 != 0 {
            self.subglobal = new_pos;
        }
        if scroll & 0x02 != 0 {
            self.global = new_pos;
        }
        if scroll & 0x08 == 0 {
            new_pos = new_pos.wrapping_add(self.global);
            if scroll & 0x04 == 0 {
                new_pos = new_pos.wrapping_add(self.subglobal);
            }
        }
        match block_ctrl {
            0b00 => {
                if !multi {
                    self.block_pos = i32::from(new_pos) << 8;
                    self.block_scale = 0x100 - i32::from(new_zoom);
                }
                self.pos = self.block_pos;
            }
            0b10 => self.pos = self.block_pos,
            0b11 => self.pos += self.block_scale * 16,
            _ => {}
        }
    }
}

pub(super) fn walk_sprite_list(
    spriteram: &[u8],
    state: SpriteRamState,
    limit: u32,
    visible_y: i32,
    visible_height: i32,
) -> SpriteWalkResult {
    const H_START: i32 = 46;
    const H_VIS: i32 = 320;
    let mut r = SpriteWalkResult {
        entries: Vec::new(),
        end_state: state,
        visited: 0,
        drawn: 0,
        culled: 0,
        jumps: 0,
        commands: 0,
        end_slot: -1,
    };
    let mut limit = limit;
    if limit > SPRITE_WALK_BUDGET {
        limit = SPRITE_WALK_BUDGET;
    }
    let mut state = state;
    let mut x = Axis::default();
    let mut y = Axis::default();
    let mut color = 0u8;
    let mut multi = false;
    let mut visited = 0u32;
    let mut offs: i32 = 0;
    while offs < 0x400 && visited < limit {
        visited += 1;
        let bank = u32::from(state.bank);
        let base = bank as usize * SPRITE_BANK_STRIDE + offs as usize * 16;
        if base + 16 > spriteram.len() {
            break;
        }
        let spr = &spriteram[base..base + 16];
        let mut e = SpriteWalkEntry {
            slot: offs as u32,
            bank,
            jump: -1,
            scale_x: 0x100,
            scale_y: 0x100,
            ..Default::default()
        };
        for i in 0..8 {
            e.words[i] = u16::from_be_bytes([spr[2 * i], spr[2 * i + 1]]);
        }
        let w0 = e.words[0];
        let w1 = e.words[1];
        let w2 = e.words[2];
        let w3 = e.words[3];
        let w4 = e.words[4];
        let w5 = e.words[5];
        let w6 = e.words[6];

        if w3 & 0x8000 != 0 {
            e.command = true;
            r.commands += 1;
            state.flipscreen = (w5 & 0x2000) != 0;
            state.extra_planes = ((w5 >> 8) & 3) as u8;
            state.pen_mask = (state.extra_planes << 4) | 0x0f;
            state.trails = (w5 & 0x0002) != 0;
            state.bank = (w5 & 0x0001) != 0;
        }
        if w6 & 0x8000 != 0 {
            let target = i32::from(w6 & 0x03ff);
            if target == offs {
                e.list_end = true;
                r.end_slot = offs;
                r.entries.push(e);
                break;
            }
            e.jump = target;
            r.jumps += 1;
            offs = target - 1;
        }

        let spritecont = (w4 >> 8) as u8;
        e.control = spritecont;
        if spritecont & 0x04 == 0 {
            color = (w4 & 0xff) as u8;
        }
        e.color = color;
        let scroll_mode = ((w2 >> 12) & 0x0f) as u8;
        x.update(
            scroll_mode,
            w2 & 0x0fff,
            multi,
            (spritecont >> 6) & 3,
            (w1 & 0xff) as u8,
        );
        y.update(
            scroll_mode,
            w3 & 0x0fff,
            multi,
            (spritecont >> 4) & 3,
            (w1 >> 8) as u8,
        );
        multi = (spritecont & 0x08) != 0;

        e.tile = u32::from(w0) | (u32::from(w5 & 0x0001) << 16);
        e.raw_x = x.pos;
        e.raw_y = y.pos;
        e.scale_x = x.block_scale;
        e.scale_y = y.block_scale;
        e.x = if state.flipscreen {
            (512 << 8) - x.block_scale * 16 - x.pos
        } else {
            x.pos
        };
        e.y = if state.flipscreen {
            (256 << 8) - y.block_scale * 16 - y.pos
        } else {
            y.pos
        };
        let flip_x = (spritecont & 0x01) != 0;
        let flip_y = (spritecont & 0x02) != 0;
        e.flip_x = if state.flipscreen { !flip_x } else { flip_x };
        e.flip_y = if state.flipscreen { !flip_y } else { flip_y };
        if e.tile != 0 {
            e.culled = e.x + e.scale_x * 16 <= (H_START << 8)
                || e.x > ((H_START + H_VIS - 1) << 8)
                || e.y + e.scale_y * 16 <= (visible_y << 8)
                || e.y > ((visible_y + visible_height - 1) << 8);
            e.drawn = !e.culled;
        }
        r.culled += u32::from(e.culled);
        r.drawn += u32::from(e.drawn);
        r.entries.push(e);
        offs += 1;
    }
    r.visited = visited;
    r.end_state = state;
    r
}

fn sprites_json(
    m: &Machine,
    walk: &SpriteWalkResult,
    start: &SpriteRamState,
    drawn_only: bool,
) -> Value {
    let writer_pcs = m.installed_sprite_writers();
    let mut entries = Vec::new();
    let mut banks_read = Vec::new();
    let mut switches = Vec::new();
    let mut seen_banks = BTreeSet::new();
    let mut last_used = Value::Null;
    for (i, e) in walk.entries.iter().enumerate() {
        if seen_banks.insert(e.bank) {
            banks_read.push(e.bank);
        }
        let any = e.words.iter().any(|&word| word != 0);
        if any {
            last_used = json!([e.bank, e.slot]);
        }
        if i + 1 < walk.entries.len() && walk.entries[i + 1].bank != e.bank {
            switches.push(json!([e.bank, e.slot, walk.entries[i + 1].bank]));
        }
        if drawn_only && !e.drawn {
            continue;
        }
        let mut notes = Vec::new();
        if e.command {
            notes.push(format!(
                "command: bank {}, flipscreen {}, extra planes {}, trails {}",
                e.words[5] & 1,
                if e.words[5] & 0x2000 != 0 { 1 } else { 0 },
                (e.words[5] >> 8) & 3,
                if e.words[5] & 2 != 0 { 1 } else { 0 }
            ));
        }
        if e.list_end {
            notes.push("list end (jump to itself)".to_owned());
        } else if e.jump >= 0 {
            notes.push(format!("jump to 0x{:03x}", e.jump));
        }
        if e.culled {
            notes.push("culled: outside the scanout crop".to_owned());
        }
        let mut entry = json!({
            "slot": e.slot,
            "bank": e.bank,
            "address": GRAPHICS_BASE
                + e.bank * SPRITE_BANK_STRIDE as u32
                + e.slot * 16,
            "words": e.words,
            "tile": e.tile,
            "color": e.color,
            "x": f64::from(e.x) / 256.0,
            "y": f64::from(e.y) / 256.0,
            "raw_x": f64::from(e.raw_x) / 256.0,
            "raw_y": f64::from(e.raw_y) / 256.0,
            "scale_x": e.scale_x,
            "scale_y": e.scale_y,
            "flip_x": e.flip_x,
            "flip_y": e.flip_y,
            "control": e.control,
            "drawn": e.drawn,
            "culled": e.culled,
            "notes": notes,
        });
        if !writer_pcs.is_empty() {
            entry["writer_pc"] = json!(writer_pcs[e.bank as usize * 0x800 + e.slot as usize]);
        }
        entries.push(entry);
    }
    json!({
        "entries": entries,
        "summary": {
            "start_bank": u32::from(start.bank),
            "start_flipscreen": start.flipscreen,
            "end": if walk.end_slot >= 0 {
                json!(walk.end_slot)
            } else {
                Value::Null
            },
            "jumps": walk.jumps,
            "commands": walk.commands,
            "drawn": walk.drawn,
            "culled": walk.culled,
            "visited": walk.visited,
            "banks_read": banks_read,
            "switches": switches,
            "last_used": last_used,
            "end_state": {
                "bank": u32::from(walk.end_state.bank),
                "flipscreen": walk.end_state.flipscreen,
                "extra_planes": walk.end_state.extra_planes,
                "trails": walk.end_state.trails,
            },
        },
    })
}

pub(super) fn sprites(m: &mut Machine, p: &Args<'_>) -> Result<Value, String> {
    let start_bank = p.num::<u8>("start_bank")?.unwrap_or(0);
    if start_bank > 1 {
        return Err("start_bank must be 0 or 1".to_owned());
    }
    let limit = p.num::<u32>("limit")?.unwrap_or(SPRITE_WALK_BUDGET);
    if !(1..=SPRITE_WALK_BUDGET).contains(&limit) {
        return Err(format!(
            "limit must be 1..{SPRITE_WALK_BUDGET} (the renderer walks at most {SPRITE_WALK_BUDGET} entries per frame)"
        ));
    }
    let start_flip = p.boolean("start_flipscreen")?.unwrap_or(false);
    let drawn_only = p.boolean("drawn_only")?.unwrap_or(true);
    let ram = &m.graphics[..SPRITE_RAM_SIZE];
    let start = SpriteRamState {
        bank: start_bank != 0,
        flipscreen: start_flip,
        ..SpriteRamState::default()
    };
    let visible_y = m.roms.video.visible_y as i32;
    let visible_height = m.roms.video.visible_height as i32;
    let walk = walk_sprite_list(ram, start, limit, visible_y, visible_height);
    let mut r = sprites_json(m, &walk, &start, drawn_only);
    r["frame"] = json!(m.frame);
    r["address"] = json!(GRAPHICS_BASE);
    let writer_pcs = m.installed_sprite_writers();
    if writer_pcs.is_empty() {
        r["writers"] = Value::Null;
    } else {
        r["writers"] = json!(writer_pcs);
    }
    if p.boolean("raw")?.unwrap_or(false) {
        r["length"] = json!(SPRITE_RAM_SIZE);
        r["hex"] = json!(super::memory::hex_encode(ram));
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use f3rt_video::config::Geometry;
    use f3rt_video::{DecodedSpriteEntry, decode_sprite_list};

    use super::*;

    fn sprite_words(ram: &mut [u8], bank: usize, slot: usize, words: [u16; 8]) {
        let start = bank * SPRITE_BANK_STRIDE + slot * 16;
        for (pair, word) in ram[start..start + 16]
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(words)
        {
            *pair = word.to_be_bytes();
        }
    }

    fn renderer_list(ram: &[u8], state: &mut SpriteRamState) -> Vec<DecodedSpriteEntry> {
        let geometry = Geometry::default();
        let visible =
            geometry.first_line() as i32..(geometry.first_line() + geometry.height()) as i32;
        let mut out = vec![DecodedSpriteEntry::default(); 1024];
        let n = decode_sprite_list(ram, visible, &mut out, state, true, None);
        out.truncate(n);
        out
    }

    fn visible() -> (i32, i32) {
        let geometry = Geometry::default();
        (geometry.first_line() as i32, geometry.height() as i32)
    }

    #[test]
    fn matches_renderer_on_bank_jump_and_flip() {
        let mut ram = vec![0u8; SPRITE_RAM_SIZE];
        sprite_words(&mut ram, 0, 0, [5, 0, 100, 50, 0, 0, 0, 0]);
        sprite_words(&mut ram, 0, 1, [0, 0, 0, 0x8000, 0, 0x0001, 0, 0]);
        sprite_words(&mut ram, 1, 2, [7, 0, 200, 60, 0, 0, 0x8000 | 5, 0]);
        sprite_words(&mut ram, 1, 5, [0, 0, 0, 0x8000, 0, 0x2001, 0, 0]);
        sprite_words(&mut ram, 1, 6, [9, 0, 100, 50, 0, 0, 0, 0]);
        sprite_words(&mut ram, 1, 7, [10, 0, 200, 50, 0x0100, 0, 0, 0]);
        sprite_words(&mut ram, 1, 8, [0, 0, 0, 0, 0, 0, 0x8000 | 8, 0]);

        let start = SpriteRamState::default();
        let (vis_y, vis_h) = visible();
        let walk = walk_sprite_list(&ram, start, 1024, vis_y, vis_h);

        let slots: Vec<u32> = walk.entries.iter().map(|e| e.slot).collect();
        let banks: Vec<u32> = walk.entries.iter().map(|e| e.bank).collect();
        assert_eq!(slots, vec![0, 1, 2, 5, 6, 7, 8]);
        assert_eq!(banks, vec![0, 0, 1, 1, 1, 1, 1]);
        assert_eq!(walk.visited, 7);
        assert_eq!(walk.commands, 2);
        assert_eq!(walk.jumps, 1);
        assert_eq!(walk.end_slot, 8);
        assert!(walk.end_state.bank);
        assert!(walk.end_state.flipscreen);

        let (e0, e2, e6, e7) = (
            &walk.entries[0],
            &walk.entries[2],
            &walk.entries[4],
            &walk.entries[5],
        );
        assert!(e0.drawn);
        assert_eq!(e0.x, 100 << 8);
        assert_eq!(e2.jump, 5);
        assert!(e2.drawn);
        assert_eq!(e2.x, 200 << 8);
        assert!(!e6.drawn);
        assert!(e6.culled);
        assert_eq!(e6.raw_x, 100 << 8);
        assert_eq!(e6.x, (512 - 16 - 100) << 8);
        assert!(e7.drawn);
        assert!(!e7.flip_x);
        assert_eq!(walk.drawn, 3);
        assert_eq!(walk.culled, 3);

        let mut state = SpriteRamState::default();
        let reference = renderer_list(&ram, &mut state);
        assert_eq!(reference.len(), walk.drawn as usize);
        let mut k = 0;
        for e in &walk.entries {
            if !e.drawn {
                continue;
            }
            let r = &reference[k];
            k += 1;
            assert_eq!(e.x, r.x, "slot {}", e.slot);
            assert_eq!(e.y, r.y, "slot {}", e.slot);
            assert_eq!(e.scale_x, r.scale_x);
            assert_eq!(e.scale_y, r.scale_y);
            assert_eq!(e.tile, r.tile);
            assert_eq!(e.color, r.color);
            assert_eq!(e.flip_x, r.flip_x);
            assert_eq!(e.flip_y, r.flip_y);
        }
        assert_eq!(state.bank, walk.end_state.bank);
        assert_eq!(state.flipscreen, walk.end_state.flipscreen);
    }

    #[test]
    fn start_state_selects_bank_and_mirror() {
        let mut ram = vec![0u8; SPRITE_RAM_SIZE];
        sprite_words(&mut ram, 0, 0, [5, 0, 100, 50, 0, 0, 0, 0]);
        sprite_words(&mut ram, 1, 0, [6, 0, 200, 50, 0, 0, 0, 0]);
        let start = SpriteRamState {
            bank: true,
            flipscreen: true,
            ..SpriteRamState::default()
        };
        let (vis_y, vis_h) = visible();
        let walk = walk_sprite_list(&ram, start, 1, vis_y, vis_h);
        assert_eq!(walk.entries.len(), 1);
        assert_eq!(walk.entries[0].tile, 6);
        assert_eq!(walk.entries[0].bank, 1);
        assert_eq!(walk.entries[0].x, (512 - 16 - 200) << 8);
        let mut reference = start;
        let reference = renderer_list(&ram, &mut reference);
        assert!(!reference.is_empty());
        assert_eq!(reference[0].tile, 6);
    }

    #[test]
    fn traversal_budget_is_renderer_budget() {
        let mut ram = vec![0u8; SPRITE_RAM_SIZE];
        sprite_words(&mut ram, 0, 0, [5, 0, 100, 50, 0, 0, 0, 0]);
        sprite_words(&mut ram, 0, 1, [0, 0, 0, 0, 0, 0, 0x8000, 0]);
        let (vis_y, vis_h) = visible();
        let walk = walk_sprite_list(&ram, SpriteRamState::default(), 100000, vis_y, vis_h);
        assert_eq!(walk.visited, SPRITE_WALK_BUDGET);
        assert_eq!(walk.entries.len(), SPRITE_WALK_BUDGET as usize);
        let mut state = SpriteRamState::default();
        assert_eq!(renderer_list(&ram, &mut state).len(), walk.drawn as usize);
        assert_eq!(
            walk_sprite_list(&ram, SpriteRamState::default(), 4, vis_y, vis_h).visited,
            4
        );
    }
}
