use std::fmt::Write as _;

use crate::config::{FlickerHold, Follow};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoBackend {
    Cpu,
    Gpu,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnhancementKind {
    FullDetail,
    FlickerHold,
}

impl EnhancementKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FullDetail => "full_detail",
            Self::FlickerHold => "flicker_hold",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnhancementEntry {
    pub name: String,
    pub kind: EnhancementKind,
    pub backends: Vec<VideoBackend>,
    pub enabled: bool,
}

#[derive(Clone, Debug, Default)]
pub struct EnhancementSet {
    entries: Vec<EnhancementEntry>,
    holds: Vec<FlickerHold>,
    game_frame_counter: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlickerHoldStage {
    pub name: String,
    pub group_class: u8,
    pub anchor_class: u8,
    pub period: u8,
    pub follow: Follow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnhancementStage {
    FullDetail { visible_y: i32, visible_height: i32 },
    FlickerHold(FlickerHoldStage),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderPlan {
    pub game_frame_counter: u32,
    pub stages: Vec<EnhancementStage>,
}

impl EnhancementSet {
    pub fn new(entries: Vec<EnhancementEntry>) -> Self {
        Self {
            entries,
            holds: Vec::new(),
            game_frame_counter: 0,
        }
    }

    pub fn from_config(default_set: &str, game_frame_counter: u32, holds: &[FlickerHold]) -> Self {
        let mut entries = Vec::with_capacity(holds.len() + usize::from(default_set == "commandw"));
        if default_set == "commandw" {
            entries.push(EnhancementEntry {
                name: "full-detail".to_string(),
                kind: EnhancementKind::FullDetail,
                backends: vec![VideoBackend::Cpu, VideoBackend::Gpu],
                enabled: true,
            });
        }
        for hold in holds {
            entries.push(EnhancementEntry {
                name: hold.name.to_string(),
                kind: EnhancementKind::FlickerHold,
                backends: vec![VideoBackend::Gpu],
                enabled: true,
            });
        }
        Self {
            entries,
            holds: holds.to_vec(),
            game_frame_counter,
        }
    }

    pub fn game() -> Self {
        crate::config::game_enhancements()
    }

    pub fn push_entry(&mut self, entry: EnhancementEntry) {
        self.entries.push(entry);
    }

    pub fn entries(&self) -> &[EnhancementEntry] {
        &self.entries
    }

    pub fn override_setting(&mut self, setting: &str) -> Result<(), String> {
        let Some((name, value)) = setting.split_once('=') else {
            return Err("--enhance expects NAME=on|off".to_string());
        };
        let enabled = match value {
            "on" => true,
            "off" => false,
            _ => return Err("--enhance expects NAME=on|off".to_string()),
        };
        self.set(name, enabled)
    }

    pub fn set(&mut self, name: &str, enabled: bool) -> Result<(), String> {
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.name == name) else {
            return Err(format!("Unknown enhancement '{name}'"));
        };
        entry.enabled = enabled;
        Ok(())
    }

    pub fn is_enabled(&self, name: &str, backend: VideoBackend) -> bool {
        self.entries
            .iter()
            .find(|entry| entry.name == name)
            .is_some_and(|entry| entry.enabled && entry.backends.contains(&backend))
    }

    pub fn full_detail_enabled(&self) -> bool {
        self.is_enabled("full-detail", VideoBackend::Cpu)
            || self.is_enabled("full-detail", VideoBackend::Gpu)
    }

    pub fn render_plan(
        &self,
        backend: VideoBackend,
        visible_y: i32,
        visible_height: i32,
    ) -> RenderPlan {
        let mut stages = Vec::new();
        for entry in &self.entries {
            if !(entry.enabled && entry.backends.contains(&backend)) {
                continue;
            }
            match entry.kind {
                EnhancementKind::FullDetail => stages.push(EnhancementStage::FullDetail {
                    visible_y,
                    visible_height,
                }),
                EnhancementKind::FlickerHold => {
                    if let Some(hold) = self.holds.iter().find(|hold| hold.name == entry.name) {
                        stages.push(EnhancementStage::FlickerHold(FlickerHoldStage {
                            name: entry.name.clone(),
                            group_class: hold.group_class,
                            anchor_class: hold.anchor_class,
                            period: hold.period,
                            follow: hold.follow,
                        }));
                    }
                }
            }
        }
        RenderPlan {
            game_frame_counter: self.game_frame_counter,
            stages,
        }
    }

    pub fn list(&self) -> String {
        let mut out = String::new();
        for entry in &self.entries {
            let _ = writeln!(out, "{} {}", entry.kind.as_str(), entry.name);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_set() -> EnhancementSet {
        EnhancementSet::new(vec![
            EnhancementEntry {
                name: "full-detail".to_string(),
                kind: EnhancementKind::FullDetail,
                backends: vec![VideoBackend::Cpu, VideoBackend::Gpu],
                enabled: true,
            },
            EnhancementEntry {
                name: "object-shadow".to_string(),
                kind: EnhancementKind::FlickerHold,
                backends: vec![VideoBackend::Gpu],
                enabled: true,
            },
        ])
    }

    #[test]
    fn render_plan_selects_backend_entries_and_keeps_order() {
        use crate::config::FlickerHold;

        let holds = [
            FlickerHold {
                name: "object-shadow",
                group_class: 2,
                anchor_class: 1,
                period: 2,
                follow: Follow::SelfFollow,
            },
            FlickerHold {
                name: "anchor-shadow",
                group_class: 4,
                anchor_class: 3,
                period: 3,
                follow: Follow::Anchor,
            },
        ];
        let mut set = EnhancementSet::from_config("commandw", 0x408328, &holds);
        let gpu = set.render_plan(VideoBackend::Gpu, 24, 232);
        assert_eq!(gpu.game_frame_counter, 0x408328);
        assert_eq!(gpu.stages.len(), 3);
        assert_eq!(
            gpu.stages[0],
            EnhancementStage::FullDetail {
                visible_y: 24,
                visible_height: 232
            }
        );
        assert_eq!(
            gpu.stages[1],
            EnhancementStage::FlickerHold(FlickerHoldStage {
                name: "object-shadow".to_string(),
                group_class: 2,
                anchor_class: 1,
                period: 2,
                follow: Follow::SelfFollow,
            })
        );
        assert_eq!(
            gpu.stages[2],
            EnhancementStage::FlickerHold(FlickerHoldStage {
                name: "anchor-shadow".to_string(),
                group_class: 4,
                anchor_class: 3,
                period: 3,
                follow: Follow::Anchor,
            })
        );

        let cpu = set.render_plan(VideoBackend::Cpu, 24, 232);
        assert_eq!(
            cpu.stages,
            [EnhancementStage::FullDetail {
                visible_y: 24,
                visible_height: 232
            }]
        );

        set.override_setting("full-detail=off").unwrap();
        assert!(
            set.render_plan(VideoBackend::Cpu, 24, 232)
                .stages
                .is_empty()
        );
        set.override_setting("object-shadow=off").unwrap();
        assert_eq!(set.render_plan(VideoBackend::Gpu, 24, 232).stages.len(), 1);
        assert!(!set.full_detail_enabled());

        let other = EnhancementSet::from_config("landmakrj", 0, &holds);
        assert_eq!(other.render_plan(VideoBackend::Gpu, 0, 0).stages.len(), 2);
        assert!(!other.full_detail_enabled());
    }

    #[test]
    fn overrides_toggle_entries_and_reject_invalid_syntax() {
        let mut set = sample_set();
        assert!(set.is_enabled("full-detail", VideoBackend::Cpu));
        assert!(set.is_enabled("full-detail", VideoBackend::Gpu));
        assert!(!set.is_enabled("object-shadow", VideoBackend::Cpu));
        assert!(set.is_enabled("object-shadow", VideoBackend::Gpu));

        set.override_setting("full-detail=off").unwrap();
        assert!(!set.is_enabled("full-detail", VideoBackend::Gpu));
        set.override_setting("full-detail=on").unwrap();
        assert!(set.is_enabled("full-detail", VideoBackend::Gpu));

        assert_eq!(
            set.override_setting("invalid"),
            Err("--enhance expects NAME=on|off".to_string())
        );
        assert_eq!(
            set.override_setting("=on"),
            Err("Unknown enhancement ''".to_string())
        );
    }

    #[test]
    fn list_prints_kind_and_name() {
        let set = sample_set();
        assert_eq!(
            set.list(),
            "full_detail full-detail\nflicker_hold object-shadow\n"
        );
    }

    mod properties {
        use super::*;
        use proptest::prelude::*;

        #[derive(Clone, Debug)]
        enum Op {
            Set(usize, bool),
            Override(usize, bool),
            Malformed(usize, &'static str),
            Query(usize, bool),
            List,
        }

        const NAMES: [&str; 6] = ["detail", "shadow", "", " Detail", "shadow ", "absent"];

        fn operation() -> impl Strategy<Value = Op> {
            prop_oneof![
                (0usize..6, any::<bool>()).prop_map(|(name, on)| Op::Set(name, on)),
                (0usize..6, any::<bool>()).prop_map(|(name, on)| Op::Override(name, on)),
                (
                    0usize..6,
                    prop::sample::select(&["", "=ON", "=on=off", "= on", "="][..])
                )
                    .prop_map(|(name, suffix)| Op::Malformed(name, suffix)),
                (0usize..6, any::<bool>()).prop_map(|(name, gpu)| Op::Query(name, gpu)),
                Just(Op::List),
            ]
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(384))]

            #[test]
            fn from_config_entries_match_holds_for_any_default_set(
                default_set in prop::sample::select(&["commandw", "landmakrj", ""][..]),
                holds in prop::collection::vec(0u8..255, 0..8),
            ) {
                let holds: Vec<FlickerHold> = holds.into_iter().map(|period| FlickerHold {
                    name: "hold",
                    group_class: 3,
                    anchor_class: 1,
                    period: period.max(2),
                    follow: Follow::SelfFollow,
                }).collect();
                let set = EnhancementSet::from_config(default_set, 0x408328, &holds);
                prop_assert_eq!(set.entries().len(), holds.len() + usize::from(default_set == "commandw"));
                prop_assert_eq!(set.full_detail_enabled(), default_set == "commandw");
                let gpu = set.render_plan(VideoBackend::Gpu, 0, 0);
                prop_assert_eq!(gpu.stages.len(), set.entries().len());
                let cpu = set.render_plan(VideoBackend::Cpu, 0, 0);
                prop_assert_eq!(cpu.stages.len(), usize::from(default_set == "commandw"));
            }

            #[test]
            fn enhancement_table_matches_first_entry_and_override_history(
                table in prop::collection::vec((0usize..5, any::<bool>(), 0u8..4, any::<bool>()), 0..16),
                ops in prop::collection::vec(operation(), 0..70),
            ) {
                use std::collections::BTreeMap;

                let mut model = BTreeMap::new();
                let mut listing = String::new();
                let entries = table.into_iter().map(|(id, full, mask, enabled)| {
                    model.entry(id).or_insert((mask, enabled));
                    listing.push_str(&format!("{} {}\n", if full { "full_detail" } else { "flicker_hold" }, NAMES[id]));
                    EnhancementEntry {
                        name: NAMES[id].into(),
                        kind: if full { EnhancementKind::FullDetail } else { EnhancementKind::FlickerHold },
                        backends: [VideoBackend::Cpu, VideoBackend::Gpu].into_iter().enumerate()
                            .filter_map(|(bit, backend)| (mask & (1 << bit) != 0).then_some(backend)).collect(),
                        enabled,
                    }
                }).collect();
                let mut set = EnhancementSet::new(entries);
                for op in ops {
                    match op {
                        Op::Set(id, on) | Op::Override(id, on) => {
                            let name = NAMES[id];
                            let result = if matches!(op, Op::Set(..)) {
                                set.set(name, on)
                            } else {
                                set.override_setting(&format!("{name}={}", if on { "on" } else { "off" }))
                            };
                            let expected = model.get_mut(&id).map(|(_, enabled)| *enabled = on)
                                .ok_or_else(|| format!("Unknown enhancement '{name}'"));
                            prop_assert_eq!(result, expected);
                        }
                        Op::Malformed(id, suffix) => {
                            prop_assert_eq!(set.override_setting(&format!("{}{suffix}", NAMES[id])),
                                Err("--enhance expects NAME=on|off".into()));
                        }
                        Op::Query(id, gpu) => {
                            let expected = model.get(&id).is_some_and(|&(mask, on)| on && mask & (1 << u8::from(gpu)) != 0);
                            let backend = if gpu { VideoBackend::Gpu } else { VideoBackend::Cpu };
                            prop_assert_eq!(set.is_enabled(NAMES[id], backend), expected);
                        }
                        Op::List => prop_assert_eq!(set.list(), listing.as_str()),
                    }
                    for (id, name) in NAMES.into_iter().enumerate() {
                        let (mask, enabled) = model.get(&id).copied().unwrap_or((0, false));
                        prop_assert_eq!(set.is_enabled(name, VideoBackend::Cpu), enabled && (mask & 1 != 0));
                        prop_assert_eq!(set.is_enabled(name, VideoBackend::Gpu), enabled && (mask & 2 != 0));
                    }
                }
                prop_assert_eq!(set.list(), listing);
            }
        }
    }
}
