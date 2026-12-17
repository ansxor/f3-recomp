use std::collections::HashMap;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use f3rt_frontend::capture_io::{WavWriter, write_bmp, write_bytes};
use f3rt_frontend::oracle::OracleVerifier;
use f3rt_frontend::state::{load_slot, write_slot};
use f3rt_machine::Machine;
use f3rt_machine::cpu_abi::{F3Cpu, f3_cc_flush};
use f3rt_machine::crc32::{crc32, crc32_pixels};
use f3rt_video::config::NATIVE_WIDTH;
use f3rt_video::game::{ALL_LAYERS, LAYER_COUNT};
use serde_json::{Value, json};

use super::{Args, Defaults};
use crate::frontend::FrontendHost;

use crate::tool::audio::{AudioCapture, Output};

#[cfg(test)]
mod properties;

fn not_initialized() -> String {
    "not initialized: call init first".to_owned()
}

fn crc_text(crc: u32) -> String {
    format!("0x{crc:08x}")
}

fn base64_encode(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    const BREAKS: [char; 3] = [' ', '\r', '\n'];
    let compact;
    let text = if input.contains(BREAKS) {
        compact = input.replace(BREAKS, "");
        compact.as_str()
    } else {
        input
    };
    let engine = if text.ends_with('=') {
        &STANDARD
    } else {
        &STANDARD_NO_PAD
    };
    engine
        .decode(text)
        .map_err(|e| format!("invalid base64: {e}"))
}

fn num_array_u32(p: &Args<'_>, key: &str) -> Result<Option<Vec<u32>>, String> {
    let Some(raw) = p.value(key) else {
        return Ok(None);
    };
    let items = raw
        .as_array()
        .ok_or_else(|| format!("'{key}' must be an array"))?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        out.push(super::number::<u32>(item, key)?);
    }
    Ok(Some(out))
}

fn layer_mask(p: &Args<'_>, key: &str) -> Result<u32, String> {
    let mask = p.num::<u32>(key)?.unwrap_or(ALL_LAYERS);
    if mask == 0 || (mask & !ALL_LAYERS) != 0 {
        return Err(format!(
            "'{key}' must select layers in bits 0..{} (1..{ALL_LAYERS})",
            LAYER_COUNT - 1
        ));
    }
    Ok(mask)
}

fn frame_crc(m: &mut Machine) -> u32 {
    crc32_pixels(m.native_pixels())
}

fn encode_png(pixels: &[u32], width: u32, height: u32) -> Result<Vec<u8>, String> {
    let count = (width as usize).saturating_mul(height as usize);
    let mut raw = Vec::with_capacity(count * 3);
    for &p in pixels.iter().take(count) {
        raw.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
    }
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|error| format!("PNG compression failed: {error}"))?;
        writer
            .write_image_data(&raw)
            .map_err(|error| format!("PNG compression failed: {error}"))?;
    }
    Ok(out)
}

fn load_blob_atomic(m: &mut Machine, blob: &[u8]) -> Result<(), String> {
    if blob.len() != m.state_size() {
        return Err(format!(
            "state is {} bytes but this machine's state is {}",
            blob.len(),
            m.state_size()
        ));
    }
    m.load_state(blob)
        .map_err(|error| format!("state load failed, machine unchanged: {error}"))
}

pub(super) struct Session<'a> {
    host: &'a FrontendHost,
    defaults: Defaults,
    machine: Option<Machine>,
    verifier: Option<Box<OracleVerifier>>,
    slots: HashMap<String, Vec<u8>>,
}

impl<'a> Session<'a> {
    pub(super) fn new(host: &'a FrontendHost, defaults: Defaults) -> Self {
        Self {
            host,
            defaults,
            machine: None,
            verifier: None,
            slots: HashMap::new(),
        }
    }

    pub(super) fn call(
        &mut self,
        name: &str,
        p: &Args<'_>,
    ) -> Result<(Value, Option<Vec<u8>>), String> {
        match name {
            "init" => Ok((self.init(p)?, None)),
            "shutdown" => Ok((self.shutdown(), None)),
            "reset" => Ok((self.reset()?, None)),
            "step" => Ok((self.step(p)?, None)),
            "set_input" => Ok((self.set_input(p)?, None)),
            "regs" => Ok((self.regs()?, None)),
            "crc" => Ok((self.crc()?, None)),
            "audio_stats" => Ok((self.audio_stats()?, None)),
            "save_state" => Ok((self.save_state(p)?, None)),
            "load_state" => Ok((self.load_state(p)?, None)),
            "screenshot" => self.screenshot(p),
            "video_diff" => Ok((self.video_diff(p)?, None)),
            "read" => {
                let m = self.machine_mut()?;
                Ok((super::memory::read(m, p)?, None))
            }
            "write" => {
                let m = self.machine_mut()?;
                Ok((super::memory::write(m, p)?, None))
            }
            "sprites" => {
                let m = self.machine_mut()?;
                Ok((super::sprites::sprites(m, p)?, None))
            }
            other => Err(format!("unknown tool: {other}")),
        }
    }

    fn machine_mut(&mut self) -> Result<&mut Machine, String> {
        self.machine.as_mut().ok_or_else(not_initialized)
    }

    fn destroy(&mut self) {
        self.verifier = None;
        self.machine = None;
        self.slots.clear();
    }

    fn init(&mut self, p: &Args<'_>) -> Result<Value, String> {
        let rom_dir = p
            .str("rom_dir")?
            .map(Path::new)
            .unwrap_or(&self.defaults.rom_dir);
        let set = p.str("set")?.unwrap_or(&self.defaults.set);
        let game_video = p.boolean("game_video")?.unwrap_or(self.defaults.game_video);
        let sprite_writers = p
            .boolean("sprite_writers")?
            .unwrap_or(self.defaults.sprite_writers);
        let video_diff = p.boolean("video_diff")?.unwrap_or(false);
        let eeprom = p
            .str("eeprom")?
            .map(Path::new)
            .unwrap_or(&self.defaults.eeprom);
        if rom_dir.as_os_str().is_empty() {
            return Err(
                "no ROM directory: pass rom_dir, --rom-dir, or build with F3RT_DEFAULT_ROM_DIR"
                    .to_owned(),
            );
        }
        self.machine = None;
        self.verifier = None;
        self.slots.clear();
        let mut machine =
            crate::tool::open_machine(self.host, rom_dir, set, game_video || video_diff)?;
        if sprite_writers {
            machine.enable_sprite_writers();
        }
        let verifier = if video_diff {
            Some(Box::new(OracleVerifier::new(
                &machine.graphics_assets,
                &machine.roms.video,
            )))
        } else {
            None
        };
        if !eeprom.as_os_str().is_empty() {
            machine.load_eeprom(eeprom)?;
        }
        let frame = machine.frame;
        let state_size = machine.state_size();
        let sample_rate = machine.audio_sample_rate();
        let height = machine.roms.video.visible_height;
        self.machine = Some(machine);
        self.verifier = verifier;
        Ok(json!({
            "set": set,
            "frame": frame,
            "state_size": state_size,
            "sample_rate": sample_rate,
            "width": NATIVE_WIDTH,
            "height": height,
            "game_video": game_video || video_diff,
            "video_diff": video_diff,
            "sprite_writers": sprite_writers,
        }))
    }

    fn shutdown(&mut self) -> Value {
        let was_initialized = self.machine.is_some();
        self.destroy();
        json!({"shutdown": true, "was_initialized": was_initialized})
    }

    fn reset(&mut self) -> Result<Value, String> {
        let Session {
            machine, verifier, ..
        } = self;
        let m = machine.as_mut().ok_or_else(not_initialized)?;
        m.reset();
        if let Some(verifier) = verifier.as_mut() {
            verifier.reset();
        }
        let frame = m.frame;
        let pc = m.cpu.pc;
        let state_crc = m.state_crc();
        Ok(json!({
            "frame": frame,
            "pc": pc,
            "state_crc": crc_text(state_crc),
        }))
    }

    fn step(&mut self, p: &Args<'_>) -> Result<Value, String> {
        let m = self.machine.as_mut().ok_or_else(not_initialized)?;
        let frames = p.num::<u64>("frames")?.unwrap_or(1);
        let audio = p.str("audio")?.unwrap_or("discard");
        let diff = p.boolean("video_diff")?.unwrap_or(false);
        let mask = layer_mask(p, "video_layer_mask")?;
        let diff_ready_frame = p
            .num::<u64>("video_diff_min_frame")?
            .unwrap_or(crate::tool::VIDEO_DIFF_MIN_FRAME);
        let stop_on_halt = p.boolean("stop_on_halt")?.unwrap_or(true);
        let want_crc = p.boolean("crc")?.unwrap_or(true);
        if audio != "discard" && audio != "capture" && audio != "wav" {
            return Err("audio must be \"discard\", \"capture\" or \"wav\"".to_owned());
        }
        let wav_path = if audio == "wav" {
            Some(p.require_str("wav_path")?)
        } else {
            if p.has("wav_path") {
                return Err("wav_path needs audio:\"wav\"".to_owned());
            }
            None
        };
        let verifier = &mut self.verifier;
        if diff && verifier.is_none() {
            return Err("video_diff needs init with video_diff:true".to_owned());
        }
        let output = if let Some(path) = wav_path {
            let path = Path::new(path);
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            Output::Wav(WavWriter::new(path, m.audio_sample_rate())?)
        } else if audio == "capture" {
            Output::Pcm(Vec::new())
        } else {
            Output::Discard
        };
        let mut audio = AudioCapture::new(output);
        let mut run = 0u64;
        let mut compared = 0u64;
        let mut skipped = 0u64;
        let mut stopped = false;
        let mut video_error: Option<String> = None;
        while run < frames {
            let ok = m.run_frame()?;
            if let Some(verifier) = verifier.as_mut() {
                verifier.step(m);
            }
            run += 1;
            audio.drain(m)?;
            if diff {
                let frame = m.frame;
                if frame < diff_ready_frame {
                    skipped += 1;
                } else {
                    compared += 1;
                    let Some(verifier) = verifier.as_mut() else {
                        return Err("video_diff needs init with video_diff:true".to_owned());
                    };
                    if let Err(error) = verifier.compare_layers(&*m, frame, mask) {
                        video_error = Some(error);
                        stopped = true;
                        break;
                    }
                }
            }
            if (!ok || m.cpu.halted != 0) && stop_on_halt {
                stopped = true;
                break;
            }
        }

        let frame = m.frame;
        let pc = m.cpu.pc;
        let steps = m.cpu.steps;
        let native_blocks = m.native_blocks;
        let halted = m.cpu.halted != 0;
        let cpu_stopped = m.cpu.stopped != 0;
        let frame_crc_value = if want_crc { Some(frame_crc(m)) } else { None };
        let state_crc_value = if want_crc { Some(m.state_crc()) } else { None };
        let mut r = json!({
            "frames_run": run,
            "frame": frame,
            "pc": pc,
            "steps": steps,
            "native_blocks": native_blocks,
            "halted": halted,
            "cpu_stopped": cpu_stopped,
            "stopped": stopped,
            "audio_frames": audio.frames,
            "audio_peak": audio.peak,
            "nonzero_samples": audio.nonzero,
        });
        if let Some(crc) = frame_crc_value {
            r["frame_crc"] = json!(crc_text(crc));
        }
        if let Some(crc) = state_crc_value {
            r["state_crc"] = json!(crc_text(crc));
        }
        if let Some(path) = wav_path {
            r["wav_path"] = json!(path);
        }
        if let Output::Pcm(bytes) = audio.output {
            r["audio_pcm_base64"] = Value::String(base64_encode(&bytes));
        }
        if diff {
            r["video_diff_ok"] = json!(video_error.is_none());
            r["video_diff_ready_frame"] = json!(diff_ready_frame);
            r["video_diff_compared"] = json!(compared);
            r["video_diff_skipped_frames"] = json!(skipped);
            r["video_diff_skipped"] = json!(skipped > 0);
            if let Some(error) = video_error {
                r["video_error"] = json!(error);
            }
        }
        Ok(r)
    }

    fn set_input(&mut self, p: &Args<'_>) -> Result<Value, String> {
        let Session { machine, .. } = self;
        let m = machine.as_mut().ok_or_else(not_initialized)?;
        let all = num_array_u32(p, "inputs")?;
        let system_inputs = p.num::<u8>("system_inputs")?;
        let has_mask = p.has("mask");
        if !has_mask {
            p.forbid(&["port", "pressed"], "set_input without 'mask'")?;
        }
        if let Some(inputs) = all.as_ref()
            && inputs.len() > m.inputs.len()
        {
            return Err(format!("inputs holds at most {} ports", m.inputs.len()));
        }
        let mask = if has_mask {
            Some(
                p.num::<u32>("mask")?
                    .ok_or_else(|| "missing 'mask'".to_owned())?,
            )
        } else {
            None
        };
        let port = p.num::<u8>("port")?.unwrap_or(0);
        let pressed = p.boolean("pressed")?.unwrap_or(true);
        if has_mask && usize::from(port) >= m.inputs.len() {
            return Err("port out of range".to_owned());
        }
        if let Some(inputs) = all {
            for (slot, value) in m.inputs.iter_mut().zip(inputs) {
                *slot = value;
            }
        }
        if let Some(value) = system_inputs {
            m.system_inputs = value;
        }
        if let Some(mask) = mask {
            m.set_input(usize::from(port), mask, pressed)?;
        }
        Ok(json!({
            "inputs": m.inputs,
            "system_inputs": m.system_inputs,
        }))
    }

    fn regs(&mut self) -> Result<Value, String> {
        let m = self.machine_mut()?;
        let mut cpu: F3Cpu = *m.cpu;
        f3_cc_flush(&mut cpu);
        let frame = m.frame;
        let native_blocks = m.native_blocks;
        Ok(json!({
            "pc": cpu.pc,
            "sr": u32::from(cpu.sr),
            "d": cpu.d,
            "a": cpu.a,
            "usp": cpu.usp,
            "isp": cpu.ssp,
            "msp": cpu.msp,
            "vbr": cpu.vbr,
            "sfc": cpu.sfc,
            "dfc": cpu.dfc,
            "cacr": cpu.cacr,
            "caar": cpu.caar,
            "halted": cpu.halted != 0,
            "stopped": cpu.stopped != 0,
            "steps": cpu.steps,
            "frame": frame,
            "native_blocks": native_blocks,
        }))
    }

    fn crc(&mut self) -> Result<Value, String> {
        let m = self.machine_mut()?;
        let frame = m.frame;
        let frame_crc = frame_crc(m);
        let state_crc = m.state_crc();
        Ok(json!({
            "frame": frame,
            "frame_crc": crc_text(frame_crc),
            "state_crc": crc_text(state_crc),
        }))
    }

    fn save_state(&mut self, p: &Args<'_>) -> Result<Value, String> {
        let Session { machine, slots, .. } = self;
        let m = machine.as_mut().ok_or_else(not_initialized)?;
        let slot = p.str("slot")?;
        let path = p.str("path")?;
        let inline_state = p.boolean("inline")?.unwrap_or(false);
        if slot.is_none() && path.is_none() && !inline_state {
            return Err("save_state needs a slot, a path, or inline:true".to_owned());
        }
        let mut blob = vec![0u8; m.state_size()];
        m.save_state(&mut blob)?;
        let crc = if let Some(path) = path {
            write_slot(m, Path::new(path), 1, 0, &blob)?
        } else {
            crc32(&blob)
        };
        let mut r = json!({
            "size": blob.len(),
            "state_crc": crc_text(crc),
        });
        if let Some(path) = path {
            r["path"] = json!(path);
        }
        if inline_state {
            r["base64"] = json!(base64_encode(&blob));
        }
        if let Some(slot) = slot {
            r["slot"] = json!(slot);
            slots.insert(slot.into(), blob);
        }
        Ok(r)
    }

    fn load_state(&mut self, p: &Args<'_>) -> Result<Value, String> {
        let Session { machine, slots, .. } = self;
        let m = machine.as_mut().ok_or_else(not_initialized)?;
        let slot = p.str("slot")?;
        let path = p.str("path")?;
        let inline = p.str("base64")?;
        let count =
            (slot.is_some() as usize) + (path.is_some() as usize) + (inline.is_some() as usize);
        if count != 1 {
            return Err("load_state needs exactly one of slot, path, base64".to_owned());
        }
        if let Some(path) = path {
            load_slot(m, Path::new(path), 1, 0)?;
        } else if let Some(slot) = slot {
            let blob = slots
                .get(slot)
                .ok_or_else(|| format!("no saved state in slot: {slot}"))?;
            load_blob_atomic(m, blob)?;
        } else if let Some(inline) = inline {
            let blob = base64_decode(inline)?;
            load_blob_atomic(m, &blob)?;
        }
        let frame = m.frame;
        let pc = m.cpu.pc;
        let state_crc = m.state_crc();
        Ok(json!({
            "frame": frame,
            "pc": pc,
            "state_crc": crc_text(state_crc),
        }))
    }

    fn screenshot(&mut self, p: &Args<'_>) -> Result<(Value, Option<Vec<u8>>), String> {
        let Session { machine, .. } = self;
        let m = machine.as_mut().ok_or_else(not_initialized)?;
        let path = p.str("path")?;
        let frame = m.frame;
        let pixels = m.native_pixels();
        let width = NATIVE_WIDTH;
        let height = (pixels.len() / width as usize) as u32;
        let png = encode_png(pixels, width, height)?;
        let frame_crc = crc32_pixels(pixels);
        if let Some(path) = path {
            let file = Path::new(path);
            if let Some(parent) = file.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            if file.extension().and_then(|extension| extension.to_str()) == Some("bmp") {
                write_bmp(file, pixels)?;
            } else {
                write_bytes(file, &png)?;
            }
        }
        let png_bytes = png.len();
        let mut r = json!({
            "width": width,
            "height": height,
            "frame": frame,
            "frame_crc": crc_text(frame_crc),
            "mime_type": "image/png",
            "png_bytes": png_bytes,
        });
        if let Some(path) = path {
            r["path"] = json!(path);
        }
        Ok((r, Some(png)))
    }

    fn video_diff(&mut self, p: &Args<'_>) -> Result<Value, String> {
        let m = self.machine.as_mut().ok_or_else(not_initialized)?;
        let verifier = self
            .verifier
            .as_mut()
            .ok_or_else(|| "video_diff needs init with video_diff:true (FDP oracle)".to_owned())?;
        let mask = layer_mask(p, "layer_mask")?;
        let ready_frame = p
            .num::<u64>("min_frame")?
            .unwrap_or(crate::tool::VIDEO_DIFF_MIN_FRAME);
        let frame = m.frame;
        let mut r = json!({
            "frame": frame,
            "layer_mask": mask,
            "ready_frame": ready_frame,
        });
        if frame < ready_frame {
            r["ok"] = Value::Null;
            r["skipped"] = json!(true);
            return Ok(r);
        }
        r["skipped"] = json!(false);
        match verifier.compare_layers(m, frame, mask) {
            Ok(()) => r["ok"] = json!(true),
            Err(error) => {
                r["ok"] = json!(false);
                r["error"] = json!(error);
            }
        }
        Ok(r)
    }

    fn audio_stats(&mut self) -> Result<Value, String> {
        let m = self.machine_mut()?;
        let stats = m.audio_performance_stats();
        Ok(json!({
            "commands": stats.commands,
            "rendered_frames": stats.rendered_frames,
            "voices_started": stats.voices_started,
            "render_ns": stats.render_ns,
            "voices_active": stats.voices_active,
            "sample_rate": m.audio_sample_rate(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejected_snapshot_preserves_queued_audio() {
        let mut machine = crate::tool::test_machine();
        let mut bytes = vec![0; machine.state_size()];
        machine.save_state(&mut bytes).unwrap();
        bytes[f3rt_machine::state_io::CANONICAL_F3CPU_CC_OP] = u8::MAX;

        machine.next_event();
        let queued = machine.audio.available_frames();
        assert!(queued > 0);
        assert!(load_blob_atomic(&mut machine, &bytes).is_err());
        assert_eq!(machine.audio.available_frames(), queued);
    }

    #[test]
    fn malformed_inline_state_does_not_restore_old_inputs() {
        let host = FrontendHost::new(String::new(), String::new(), String::new(), None);
        let defaults = Defaults {
            rom_dir: Default::default(),
            set: String::new(),
            game_video: false,
            sprite_writers: false,
            eeprom: Default::default(),
        };
        let mut session = Session::new(&host, defaults);
        session.machine = Some(f3rt_input::fixture::machine());
        let saved = session.save_state(&Args(&json!({"inline": true}))).unwrap();
        let mut encoded = saved["base64"].as_str().unwrap().to_owned();
        encoded.insert(1, '=');
        let live = session.machine_mut().unwrap();
        live.inputs[0] ^= 1;
        let inputs = live.inputs;

        let result = session.load_state(&Args(&json!({"base64": encoded})));
        assert!(result.is_err());
        assert_eq!(session.machine_mut().unwrap().inputs, inputs);
    }
}
