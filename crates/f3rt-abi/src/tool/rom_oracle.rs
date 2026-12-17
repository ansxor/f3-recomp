use std::path::PathBuf;

use f3rt_frontend::app::FrontendHost as _;
use f3rt_frontend::oracle::OracleVerifier;
use f3rt_input::{LOCAL_PLAYER_COUNT, apply_local_inputs};
use f3rt_machine::Machine;
use f3rt_video::config::Geometry;
use f3rt_video::game::{ALL_LAYERS, SceneSnapshot};

use crate::frontend::FrontendHost;

fn capture(machine: &Machine) -> Result<&SceneSnapshot, String> {
    machine
        .game_video
        .as_ref()
        .map(|video| video.scene_snapshot())
        .ok_or_else(|| "Game video is not installed".into())
}

fn step(
    machine: &mut Machine,
    oracle: &mut OracleVerifier,
    target: Option<&mut SceneSnapshot>,
) -> Result<(), String> {
    apply_local_inputs(machine, &[0; LOCAL_PLAYER_COUNT]);
    if !machine.run_frame_into(target)? {
        return Err(format!("Machine halted at frame {}", machine.frame));
    }
    oracle.step(machine);
    Ok(())
}

pub(super) fn run(host: &FrontendHost) -> Result<(), String> {
    let mut machine = super::open_machine(
        host,
        &PathBuf::from(host.default_rom_dir()),
        host.default_set(),
        true,
    )?;
    let config = machine.roms.video;
    let mut oracle = OracleVerifier::new(&machine.graphics_assets, &config);
    oracle.step(&machine);
    match oracle.compare_layers(&machine, machine.frame, 0) {
        Err(error) if error.contains("layer mask") => {}
        Err(error) => return Err(error),
        Ok(()) => return Err("Oracle accepted an empty video layer mask".into()),
    }
    oracle.reset();

    let mut external = SceneSnapshot::new(&config);
    step(&mut machine, &mut oracle, Some(&mut external))?;
    if external.fallback || !capture(&machine)?.fallback {
        return Err("First scanout did not exclusively reach the external snapshot".into());
    }
    external.capture_fallback(&[]);
    step(&mut machine, &mut oracle, None)?;
    if !external.fallback || capture(&machine)?.fallback {
        return Err("Scanout without a target did not return to the internal snapshot".into());
    }

    for _ in 2..900 {
        step(&mut machine, &mut oracle, None)?;
    }
    let frame = machine.frame;
    let scene = capture(&machine)?;
    if scene.fallback
        || oracle.oracle_pixels().len() != Geometry::from_video(&config).native_pixels() as usize
    {
        return Err(format!(
            "Frame {frame} did not produce native scanout in both renderers"
        ));
    }
    oracle.compare_layers(&machine, frame, ALL_LAYERS)?;
    oracle.compare_composite(scene, &machine.graphics_assets, frame)?;
    let report = oracle.report_string();
    if !report.contains("layer=composite") || !report.contains("pixel_mismatches=0") {
        return Err(format!("Unexpected oracle comparison report: {report}"));
    }

    let mut recolored = scene.clone();
    recolored.colors.fill(0x0012_3456);
    match oracle.compare_composite(&recolored, &machine.graphics_assets, frame) {
        Err(error) if error.contains(&frame.to_string()) => {}
        Err(error) => return Err(error),
        Ok(()) => return Err("Recolored snapshot matched the oracle".into()),
    }
    oracle.reset();
    let report = oracle.report_string();
    if !report.is_empty() {
        return Err(format!(
            "Oracle reset retained comparison results: {report}"
        ));
    }
    Ok(())
}
