//! The generated `program.c`, `program.h`, build lists and profile inventory.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use crate::base::error::Result;
use crate::base::output;
use crate::base::pc::Pc;
use crate::base::quoted;
use crate::discover::code_space::Region;
use crate::discover::selection::{Disposition, Mode, Tier};
use crate::emit::blocks_c::{self, PREAMBLE};
use crate::emit::layout::{self, Layout};

/// Generated file names mapped to raw contents (`program.bin` is not UTF-8).
pub type Files = Vec<(String, Vec<u8>)>;

pub const HEADER: &str = concat!(
    "#ifndef F3_GENERATED_PROGRAM_H\n#define F3_GENERATED_PROGRAM_H\n",
    "#include <f3rt/cpu_abi.h>\n",
    blocks_c::abi_guard!(),
    r#"#ifdef __cplusplus
extern "C" {
#endif
int f3_generated_register(f3_cpu *cpu);
#ifdef __cplusplus
}
#endif
#endif
"#
);

fn entry_name(layout: &Layout, pc: Pc, entry: &Disposition, tier: Tier) -> String {
    match entry {
        Disposition::ExceptionEntry(vector) => layout::exception_name(tier, *vector),
        Disposition::Native(_) | Disposition::Ram(_) | Disposition::RamException(_) => {
            layout.owner.get(&pc).cloned().unwrap_or_default()
        }
    }
}

fn exception_definition(storage: &str, (tier, vector): (Tier, u32)) -> String {
    format!(
        "{storage}void {}(f3_cpu *cpu) {{\n    F3_PROFILE_HIT_MAIN(cpu->pc);\n    f3_exception(cpu, {vector}, cpu->pc);\n}}\n",
        layout::exception_name(tier, vector)
    )
}

fn program(layout: &Layout, external_exceptions: bool, exceptions: &[(Tier, u32)]) -> String {
    let game = &layout.selection.program.game;
    let mut out = String::with_capacity(4096);
    let _ = writeln!(out, "{PREAMBLE}#include \"program.h\"");
    for func in layout.functions() {
        out.push_str(&blocks_c::declaration(&func.name));
    }
    for &entry in exceptions {
        if external_exceptions {
            out.push_str(&blocks_c::declaration(&layout::exception_name(
                entry.0, entry.1,
            )));
        } else {
            out.push_str(&exception_definition("static ", entry));
        }
    }
    out.push_str("static const f3_block translated_blocks[] = {\n");
    for (&pc, (entry, tier)) in &layout.selection.entries {
        let _ = writeln!(
            out,
            "    {{ 0x{pc:08x}u, {} }},",
            entry_name(layout, pc, entry, *tier)
        );
    }
    out.push_str("};\n");
    let exclusions = &game.exclusions;
    if !exclusions.is_empty() {
        out.push_str("static const f3_excluded_range excluded_ranges[] = {\n");
        for range in exclusions {
            let _ = writeln!(
                out,
                "    {{ 0x{:08x}u, 0x{:08x}u, {}, {} }},",
                range.start,
                range.stop,
                quoted::c(&range.reason),
                quoted::c(&range.evidence)
            );
        }
        out.push_str("};\n");
    }
    let ram = layout.selection.program.space.ram();
    if !ram.is_empty() {
        for (i, routine) in ram.iter().enumerate() {
            let _ = writeln!(out, "static const uint8_t ram_payload_{i}[] = {{");
            for (offset, byte) in routine.payload.bytes.iter().enumerate() {
                if offset % 16 == 0 {
                    out.push_str("\n    ");
                }
                let _ = write!(out, "0x{byte:02x}, ");
            }
            out.push_str("\n};\n");
        }
        out.push_str("static const f3_ram_code_range ram_code[] = {\n");
        for (i, routine) in ram.iter().enumerate() {
            let _ = writeln!(
                out,
                "    {{ 0x{:08x}u, sizeof(ram_payload_{i}), ram_payload_{i} }},",
                routine.destination
            );
        }
        out.push_str("};\n");
    }
    let _ = writeln!(
        out,
        "_Static_assert(2u * F3_ENTRY_WORDS == {:#x}u, \"ROM dispatch table size differs from layout\");",
        layout::ROM_DISPATCH_LIMIT
    );
    out.push_str(
        "f3_block_fn f3_entry_by_word[F3_ENTRY_WORDS];\nint f3_generated_register(f3_cpu *cpu) {\n",
    );
    let _ = writeln!(
        out,
        "    if (!f3_validate_main_rom(cpu, {}u, 0x{:08x}u)) return 0;",
        game.rom.bytes.len(),
        game.rom.crc32()
    );
    out.push_str(
        r#"    if (!f3_register_blocks(cpu, translated_blocks,
        sizeof(translated_blocks) / sizeof(translated_blocks[0]))) return 0;
    for (size_t i = 0; i < sizeof(translated_blocks) / sizeof(translated_blocks[0]); ++i)
        if (translated_blocks[i].address < 2u * F3_ENTRY_WORDS)
            f3_entry_by_word[translated_blocks[i].address >> 1] = translated_blocks[i].execute;
"#,
    );
    if !ram.is_empty() {
        out.push_str(
            "    if (!f3_register_ram_code(cpu, ram_code, sizeof(ram_code) / sizeof(ram_code[0]))) return 0;\n",
        );
    }
    if exclusions.is_empty() {
        out.push_str("    return f3_register_exclusions(cpu, NULL, 0);\n");
    } else {
        out.push_str("    return f3_register_exclusions(cpu, excluded_ranges, sizeof(excluded_ranges) / sizeof(excluded_ranges[0]));\n");
    }
    out.push_str("}\n");
    out
}

fn inventory(layout: &Layout, sources: &[(String, Vec<u8>)]) -> String {
    let program = &layout.selection.program;
    let rom = &program.game.rom;
    let original: Vec<Pc> = program
        .decoded
        .keys()
        .copied()
        .filter(|&pc| matches!(program.space.region(pc), Region::Rom))
        .collect();
    let (retained, hot) = layout.selection.entries.iter().fold(
        (0usize, 0usize),
        |(retained, hot), (&pc, (_, tier))| {
            if layout.is_ram(pc) {
                (retained, hot)
            } else {
                (
                    retained + 1,
                    hot + usize::from(
                        *tier == Tier::Hot && layout.selection.mode != Mode::Baseline,
                    ),
                )
            }
        },
    );
    let bytes: usize = sources.iter().map(|(_, source)| source.len()).sum();
    let entries = original
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{{\n  \"version\": 1,\n  \"region\": \"main\",\n  \"rom_crc32\": \"{:08x}\",\n  \"base\": 0,\n  \"size\": {},\n  \"entries\": [{}],\n  \"retained_entries\": {},\n  \"hot_entries\": {},\n  \"cold_entries\": {},\n  \"generated_c_bytes\": {}\n}}\n",
        rom.crc32(),
        rom.bytes.len(),
        entries,
        retained,
        hot,
        original.len() as i64 - hot as i64,
        bytes
    )
}

fn cmake_list(variable: &str, files: &[(String, Vec<u8>)]) -> String {
    let mut out = format!("set({variable}\n");
    for (name, _) in files {
        let _ = writeln!(out, "    \"${{CMAKE_CURRENT_LIST_DIR}}/{name}\"");
    }
    out.push_str(")\n");
    out
}

/// Every generated file, given the C source of each layout shard (in shard order).
pub fn files(layout: &Layout, blocks: Vec<(String, String)>) -> Files {
    let exceptions = layout.exception_entries();
    let external_exceptions = layout.selection.mode == Mode::Tiers;
    let for_tier = |tier: Tier, filename: &str| -> Option<(String, Vec<u8>)> {
        let entries: Vec<_> = exceptions
            .iter()
            .copied()
            .filter(|&(t, _)| t == tier)
            .collect();
        if !external_exceptions || entries.is_empty() {
            return None;
        }
        let mut source = String::from(PREAMBLE);
        for entry in entries {
            source.push_str(&exception_definition("", entry));
        }
        Some((filename.to_string(), source.into_bytes()))
    };
    let (hot_blocks, cold_blocks): (Vec<_>, Vec<_>) = layout
        .shards
        .iter()
        .zip(blocks)
        .partition(|(shard, _)| shard.tier == Tier::Hot);
    let to_bytes =
        |(_, (name, source)): (&layout::Shard, (String, String))| (name, source.into_bytes());
    let mut hot: Files = hot_blocks.into_iter().map(to_bytes).collect();
    hot.extend(for_tier(Tier::Hot, "exceptions_hot.c"));
    hot.push((
        "program.c".to_string(),
        program(layout, external_exceptions, &exceptions).into_bytes(),
    ));
    let mut cold: Files = cold_blocks.into_iter().map(to_bytes).collect();
    cold.extend(for_tier(Tier::Cold, "exceptions_cold.c"));
    let hot_len = hot.len();
    hot.extend(cold);
    let mut files = hot;
    let cmake = cmake_list("F3_GENERATED_SOURCES", &files)
        + &cmake_list("F3_GENERATED_HOT_SOURCES", &files[..hot_len])
        + &cmake_list("F3_GENERATED_COLD_SOURCES", &files[hot_len..]);
    let inventory = inventory(layout, &files);
    files.push(("program.h".to_string(), HEADER.as_bytes().to_vec()));
    files.push((
        "program.bin".to_string(),
        layout.selection.program.game.rom.bytes.to_vec(),
    ));
    files.push(("sources.cmake".to_string(), cmake.into_bytes()));
    files.push(("profile_inventory.json".to_string(), inventory.into_bytes()));
    files
}

fn is_shard(name: &str) -> bool {
    ["blocks_", "blocks_hot_", "blocks_cold_"]
        .iter()
        .any(|prefix| {
            name.strip_prefix(prefix)
                .and_then(|rest| rest.strip_suffix(".c"))
                .is_some_and(|digits| {
                    digits.len() >= 4 && digits.bytes().all(|b| b.is_ascii_digit())
                })
        })
}

fn obsolete(name: &str) -> bool {
    is_shard(name)
        || [
            "exceptions_hot.c",
            "exceptions_cold.c",
            "coverage.json",
            "lowering.json",
        ]
        .contains(&name)
}

/// Write `files` into `dir` and remove stale generated files an earlier emit left there.
pub fn write(dir: &Path, files: &[(String, Vec<u8>)]) -> Result<()> {
    output::write(dir, files)?;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if obsolete(name)
            && !files.iter().any(|(file, _)| file == name)
            && entry.file_type()?.is_file()
        {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}
