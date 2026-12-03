//! `runtime/frontend/frame_slots.{hpp,cpp}`: the three-slot triple buffer between the emulation
//! thread and the presenter.
//!
//! One producer calls [`FrameSlots::begin`], fills the returned slot, publishes it with
//! [`FrameSlots::publish`], and may restate the newest frame at a new scale. The consumer calls
//! [`FrameSlots::take`] and reads the held slot through a [`FrameGuard`]. Slot and scene storage
//! live behind their own mutexes so the presenter never blocks the renderer; the C++ raw pointers
//! become slot/snapshot indices.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Instant;

use f3rt_video::game::SceneSnapshot;

/// `FrameSlots::SLOT_COUNT`.
pub const SLOT_COUNT: usize = 3;

/// `FrameSnapshot`: one triple-buffer slot.
#[derive(Clone, Debug)]
pub struct FrameSnapshot {
    /// Index into the attached scene snapshots; `None` when the GPU path is off.
    pub scene_snapshot: Option<usize>,
    pub snapshot_index: usize,
    /// Software path pixels when no scene snapshot is attached.
    pub pixels: Vec<u32>,
    /// Opaque external RGBA buffer handle (`attach_buffers`), if any.
    pub rgba: Option<usize>,
    pub stride: usize,
    pub frame: u64,
    pub epoch: u64,
    pub scale: u32,
    pub start: Option<Instant>,
}

impl Default for FrameSnapshot {
    fn default() -> FrameSnapshot {
        FrameSnapshot {
            scene_snapshot: None,
            snapshot_index: 0,
            pixels: Vec::new(),
            rgba: None,
            stride: 0,
            frame: 0,
            epoch: 0,
            scale: 1,
            start: None,
        }
    }
}

#[derive(Default)]
struct Meta {
    latest: Option<usize>,
    held: Option<usize>,
    writing: Option<usize>,
    published: u64,
    seen: u64,
    /// Mirror of each slot's `snapshot_index` so `begin` never locks another slot.
    snapshot_index: [usize; SLOT_COUNT],
    attached: bool,
}

/// `FrameSlots`.
pub struct FrameSlots {
    meta: Mutex<Meta>,
    cv: Condvar,
    slots: [Mutex<FrameSnapshot>; SLOT_COUNT],
    snapshots: [Mutex<Option<Box<SceneSnapshot>>>; SLOT_COUNT],
}

impl Default for FrameSlots {
    fn default() -> FrameSlots {
        FrameSlots::new()
    }
}

impl std::fmt::Debug for FrameSlots {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("FrameSlots").finish_non_exhaustive()
    }
}

fn free_slot(meta: &Meta) -> usize {
    let mut slot = 0;
    while Some(slot) == meta.latest || Some(slot) == meta.held {
        slot += 1;
    }
    slot
}

impl FrameSlots {
    pub fn new() -> FrameSlots {
        FrameSlots {
            meta: Mutex::new(Meta::default()),
            cv: Condvar::new(),
            slots: std::array::from_fn(|_| Mutex::new(FrameSnapshot::default())),
            snapshots: std::array::from_fn(|_| Mutex::new(None)),
        }
    }

    /// `attach_snapshots`: the GPU path's three render targets.
    pub fn attach_snapshots(&self, snapshots: [Box<SceneSnapshot>; SLOT_COUNT]) {
        let attached = true;
        for (storage, snapshot) in self.snapshots.iter().zip(snapshots) {
            *storage.lock().expect("snapshot lock") = Some(snapshot);
        }
        self.meta.lock().expect("frame meta lock").attached = attached;
    }

    /// `attach_buffers`: external pixel buffers and stride for the software path.
    pub fn attach_buffers(&self, buffers: &[usize], stride: usize) {
        for (index, slot) in self.slots.iter().enumerate() {
            let mut slot = slot.lock().expect("frame slot lock");
            if let Some(buffer) = buffers.get(index) {
                slot.rgba = Some(*buffer);
            }
            slot.stride = stride;
        }
    }

    pub fn begin(&self) -> FrameWriter<'_> {
        let (slot, scene_index) = {
            let mut meta = self.meta.lock().expect("frame meta lock");
            let slot = free_slot(&meta);
            meta.writing = Some(slot);
            if !meta.attached {
                (slot, None)
            } else {
                let latest = meta.latest.map(|latest| meta.snapshot_index[latest]);
                let held = meta.held.map(|held| meta.snapshot_index[held]);
                let mut index = 0;
                while Some(index) == latest || Some(index) == held {
                    index += 1;
                }
                meta.snapshot_index[slot] = index;
                (slot, Some(index))
            }
        };
        let scene = scene_index.map(|index| self.snapshots[index].lock().expect("snapshot lock"));
        let mut guard = self.slots[slot].lock().expect("frame slot lock");
        guard.scene_snapshot = scene_index;
        guard.snapshot_index = scene_index.unwrap_or(0);
        FrameWriter {
            guard,
            scene,
            frames: self,
        }
    }

    /// `publish`: makes the writing slot the latest.
    pub fn publish(&self) {
        {
            let mut meta = self.meta.lock().expect("frame meta lock");
            meta.latest = meta.writing;
            meta.published += 1;
        }
        self.cv.notify_all();
    }

    /// `restate`: re-publishes the newest frame at a new scale.
    pub fn restate(&self, scale: u32) {
        let (latest, slot) = {
            let meta = self.meta.lock().expect("frame meta lock");
            let Some(latest) = meta.latest else {
                return;
            };
            (latest, free_slot(&meta))
        };
        let (frame, epoch, start, scene) = {
            let source = self.slots[latest].lock().expect("frame slot lock");
            (
                source.frame,
                source.epoch,
                source.start,
                source.scene_snapshot,
            )
        };
        {
            let mut target = self.slots[slot].lock().expect("frame slot lock");
            target.scene_snapshot = scene;
            target.snapshot_index = scene.unwrap_or(0);
            target.frame = frame;
            target.epoch = epoch;
            target.start = start;
            target.scale = scale;
        }
        {
            let mut meta = self.meta.lock().expect("frame meta lock");
            meta.snapshot_index[slot] = scene.unwrap_or(0);
            meta.latest = Some(slot);
            meta.published += 1;
        }
        self.cv.notify_all();
    }

    /// `take`: holds the newest published slot; `fresh` reports whether it is unseen.
    pub fn take(&self, fresh: &mut bool) -> Option<FrameGuard<'_>> {
        let held = {
            let mut meta = self.meta.lock().expect("frame meta lock");
            *fresh = meta.latest.is_some() && meta.published != meta.seen;
            if *fresh {
                meta.held = meta.latest;
                meta.seen = meta.published;
            }
            meta.held
        };
        let held = held?;
        Some(FrameGuard {
            frames: self,
            guard: self.slots[held].lock().expect("frame slot lock"),
        })
    }

    /// `unseen`: the presenter has not consumed the newest published frame yet.
    pub fn unseen(&self) -> bool {
        let meta = self.meta.lock().expect("frame meta lock");
        meta.published != meta.seen
    }

    /// `wait_unseen`: blocks until a frame is published or `stop` is set; false once stopped.
    pub fn wait_unseen(&self, stop: &AtomicBool) -> bool {
        let mut meta = self.meta.lock().expect("frame meta lock");
        while !stop.load(Ordering::Acquire) && meta.published == meta.seen {
            meta = self.cv.wait(meta).expect("frame meta lock");
        }
        !stop.load(Ordering::Acquire)
    }

    /// `wake`: unblocks waiters without publishing.
    pub fn wake(&self) {
        let _meta = self.meta.lock().expect("frame meta lock");
        self.cv.notify_all();
    }
}

/// The producer's borrow of one slot; drop it (or call [`FrameWriter::publish`]) before the next
/// `begin`/`restate`.
pub struct FrameWriter<'a> {
    guard: MutexGuard<'a, FrameSnapshot>,
    scene: Option<MutexGuard<'a, Option<Box<SceneSnapshot>>>>,
    frames: &'a FrameSlots,
}

impl<'a> FrameWriter<'a> {
    pub fn slot(&mut self) -> &mut FrameSnapshot {
        &mut self.guard
    }

    pub fn scene(&self) -> Option<&SceneSnapshot> {
        self.scene.as_ref().and_then(|scene| scene.as_deref())
    }

    pub fn scene_mut(&mut self) -> Option<&mut SceneSnapshot> {
        self.scene.as_mut().and_then(|scene| scene.as_deref_mut())
    }

    /// Publishes this slot and releases the borrow.
    pub fn publish(self) {
        self.frames.publish();
    }
}

/// The presenter's borrow of the held slot. Drop it before calling `begin`/`restate`.
pub struct FrameGuard<'a> {
    frames: &'a FrameSlots,
    guard: MutexGuard<'a, FrameSnapshot>,
}

impl<'a> FrameGuard<'a> {
    pub fn slot(&self) -> &FrameSnapshot {
        &self.guard
    }

    pub fn frame(&self) -> u64 {
        self.guard.frame
    }

    pub fn epoch(&self) -> u64 {
        self.guard.epoch
    }

    pub fn scale(&self) -> u32 {
        self.guard.scale
    }

    pub fn start(&self) -> Option<Instant> {
        self.guard.start
    }

    pub fn pixels(&self) -> &[u32] {
        &self.guard.pixels
    }

    /// The attached scene snapshot this slot points at, if the GPU path is on.
    pub fn scene(&self) -> Option<SceneGuard<'a>> {
        let index = self.guard.scene_snapshot?;
        Some(SceneGuard(
            self.frames.snapshots[index].lock().expect("snapshot lock"),
        ))
    }
}

/// Borrow of one attached scene snapshot.
pub struct SceneGuard<'a>(MutexGuard<'a, Option<Box<SceneSnapshot>>>);

impl SceneGuard<'_> {
    pub fn get(&self) -> Option<&SceneSnapshot> {
        self.0.as_deref()
    }

    pub fn get_mut(&mut self) -> Option<&mut SceneSnapshot> {
        self.0.as_deref_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use f3rt_video::VideoConfig;
    use proptest::prelude::*;
    use std::sync::Arc;

    fn snapshots() -> [Box<SceneSnapshot>; SLOT_COUNT] {
        let video = VideoConfig::default();
        [
            Box::new(SceneSnapshot::new(&video)),
            Box::new(SceneSnapshot::new(&video)),
            Box::new(SceneSnapshot::new(&video)),
        ]
    }

    fn tagged_snapshots() -> [Box<SceneSnapshot>; SLOT_COUNT] {
        let mut snapshots = snapshots();
        for (index, snapshot) in snapshots.iter_mut().enumerate() {
            snapshot.rows_version = index as u64 + 1;
        }
        snapshots
    }

    #[test]
    fn unattached_begin_cycles_the_free_slots() {
        let frames = FrameSlots::new();
        let mut first = frames.begin();
        first.slot().frame = 1;
        first.publish();
        let mut fresh = false;
        let guard = frames.take(&mut fresh).expect("held frame");
        assert!(fresh && guard.frame() == 1);
        drop(guard);
        let mut second = frames.begin();
        assert_ne!(second.slot().frame, 1, "begin reuses only the free slot");
    }

    #[test]
    fn attached_begin_avoids_the_published_and_held_scenes() {
        let frames = FrameSlots::new();
        frames.attach_snapshots(tagged_snapshots());
        let mut writer = frames.begin();
        assert_eq!(writer.slot().snapshot_index, 0);
        assert_eq!(writer.scene().unwrap().rows_version, 1);
        writer.slot().frame = 7;
        writer.publish();
        let mut fresh = false;
        let held = frames.take(&mut fresh).expect("held");
        assert!(fresh && held.frame() == 7);
        drop(held);

        let mut writer = frames.begin();
        assert_eq!(
            writer.slot().snapshot_index,
            1,
            "next scene avoids the latest"
        );
        writer.slot().frame = 8;
        writer.publish();
        let mut fresh = false;
        let held = frames.take(&mut fresh).expect("held");
        assert!(fresh && held.frame() == 8);
        drop(held);
    }

    #[test]
    fn restate_republishes_the_newest_frame_at_a_new_scale() {
        let frames = FrameSlots::new();
        frames.attach_snapshots(tagged_snapshots());
        let mut writer = frames.begin();
        writer.slot().frame = 21;
        writer.slot().epoch = 3;
        writer.slot().start = Some(Instant::now());
        let start = writer.slot().start;
        writer.publish();
        assert!(frames.unseen());

        frames.restate(4);
        assert!(frames.unseen());
        let mut fresh = false;
        let held = frames.take(&mut fresh).expect("restated");
        assert!(fresh);
        assert_eq!(held.scale(), 4);
        assert_eq!(held.frame(), 21);
        assert_eq!(held.epoch(), 3);
        assert_eq!(held.start(), start);
        assert!(held.scene().is_some());
    }

    #[test]
    fn restate_without_a_published_frame_does_nothing() {
        let frames = FrameSlots::new();
        frames.restate(2);
        assert!(!frames.unseen());
        let mut fresh = false;
        assert!(frames.take(&mut fresh).is_none());
        assert!(!fresh);
    }

    #[test]
    fn take_reports_fresh_only_for_unseen_publications() {
        let frames = FrameSlots::new();
        let mut writer = frames.begin();
        writer.slot().frame = 1;
        frames.publish();
        drop(writer);
        let mut fresh = false;
        let held = frames.take(&mut fresh).expect("held");
        assert!(fresh && held.frame() == 1);
        drop(held);
        let mut fresh = false;
        let held = frames.take(&mut fresh).expect("still held");
        assert!(!fresh && held.frame() == 1);
        drop(held);
        frames.wake();
        assert!(!frames.unseen());
    }

    #[test]
    fn wait_unseen_wakes_on_publish_and_stop() {
        let frames = Arc::new(FrameSlots::new());
        let stop = Arc::new(AtomicBool::new(false));
        let stage = Arc::new(Mutex::new(0u8));
        let producer = {
            let frames = Arc::clone(&frames);
            let stage = Arc::clone(&stage);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                while *stage.lock().unwrap() == 0 {
                    std::thread::yield_now();
                }
                let mut writer = frames.begin();
                writer.slot().frame = 5;
                frames.publish();
                drop(writer);
                while *stage.lock().unwrap() != 2 {
                    std::thread::yield_now();
                }
                stop.store(true, Ordering::Release);
                frames.wake();
            })
        };
        *stage.lock().unwrap() = 1;
        assert!(frames.wait_unseen(&stop));
        let mut fresh = false;
        let held = frames.take(&mut fresh).expect("published frame");
        assert!(fresh && held.frame() == 5);
        drop(held);
        *stage.lock().unwrap() = 2;
        assert!(!frames.wait_unseen(&stop));
        producer.join().expect("producer");
    }

    proptest! {
        /// `BeginAvoidsPublishedAndHeld`: the slot and scene chosen by `begin` are never the
        /// published or held ones.
        #[test]
        fn begin_avoids_published_and_held(steps in 1usize..80) {
            let frames = FrameSlots::new();
            frames.attach_snapshots(tagged_snapshots());
            let mut latest_scene: Option<usize> = None;
            let mut held_scene: Option<usize> = None;
            let mut latest_frame = 0u64;
            let mut tag = 0u64;
            let mut published = 0u64;
            let mut seen = 0u64;
            for step in 0..steps {
                match step % 4 {
                    0 => {
                        let mut writer = frames.begin();
                        let index = (writer.scene().expect("attached scene").rows_version - 1) as usize;
                        prop_assert_ne!(Some(index), latest_scene);
                        prop_assert_ne!(Some(index), held_scene);
                        tag += 1;
                        writer.slot().frame = tag;
                        writer.slot().epoch = 0;
                        writer.publish();
                        latest_scene = Some(index);
                        latest_frame = tag;
                        published += 1;
                    }
                    1 => {
                        if latest_scene.is_some() {
                            frames.restate(1);
                            let mut fresh = false;
                            let guard = frames.take(&mut fresh).expect("restated");
                            prop_assert!(fresh);
                            prop_assert_eq!(guard.frame(), latest_frame);
                            let index = (guard
                                .scene()
                                .expect("attached scene")
                                .get()
                                .expect("scene storage")
                                .rows_version
                                - 1) as usize;
                            prop_assert_eq!(Some(index), latest_scene);
                            drop(guard);
                            held_scene = latest_scene;
                            published += 1;
                            seen = published;
                        } else {
                            frames.restate(1);
                            prop_assert!(!frames.unseen());
                        }
                    }
                    2 => {
                        let mut fresh = false;
                        let guard = frames.take(&mut fresh);
                        let expected = latest_scene.is_some() && published != seen;
                        prop_assert_eq!(fresh, expected);
                        prop_assert_eq!(guard.is_some(), held_scene.is_some());
                        if expected {
                            seen = published;
                        }
                        drop(guard);
                    }
                    _ => {
                        frames.wake();
                        prop_assert_eq!(frames.unseen(), published != seen);
                    }
                }
            }
        }
    }
}
