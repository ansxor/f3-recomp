use f3rt_video::game::SceneClip;

/// Half-open hardware clip-window algebra.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ClipRanges {
    pub ranges: [SceneClip; Self::CAPACITY],
    pub count: usize,
}

impl ClipRanges {
    pub const CAPACITY: usize = 5;

    pub fn as_slice(&self) -> &[SceneClip] {
        &self.ranges[..self.count]
    }
}

pub(crate) fn clip_ranges(
    windows: &[SceneClip; 4],
    enabled: u32,
    inside: u32,
    invert: bool,
    left: i16,
    right: i16,
) -> ClipRanges {
    if left >= right {
        return ClipRanges::default();
    }

    let mut parts = ClipRanges::default();
    if enabled == 0 {
        if invert {
            parts.ranges[0] = SceneClip { left, right };
            parts.count = 1;
        }
        return parts;
    }
    // The union of all selected outsides is the complement of their common inside.
    let mut common_inside = SceneClip { left, right };
    for (n, window) in windows.iter().enumerate() {
        if enabled & (1 << n) == 0 {
            continue;
        }
        let window = SceneClip {
            left: left.max(window.left),
            right: right.min(window.right),
        };
        if inside & (1 << n) != 0 {
            if window.left < window.right {
                parts.ranges[parts.count] = window;
                parts.count += 1;
            }
        } else {
            common_inside.left = common_inside.left.max(window.left);
            common_inside.right = common_inside.right.min(window.right);
        }
    }
    if common_inside.left >= common_inside.right {
        if invert {
            return ClipRanges::default();
        }
        parts.ranges[0] = SceneClip { left, right };
        parts.count = 1;
        return parts;
    }
    if left < common_inside.left {
        parts.ranges[parts.count] = SceneClip {
            left,
            right: common_inside.left,
        };
        parts.count += 1;
    }
    if common_inside.right < right {
        parts.ranges[parts.count] = SceneClip {
            left: common_inside.right,
            right,
        };
        parts.count += 1;
    }

    for i in 1..parts.count {
        let part = parts.ranges[i];
        let mut j = i;
        while j > 0 && parts.ranges[j - 1].left > part.left {
            parts.ranges[j] = parts.ranges[j - 1];
            j -= 1;
        }
        parts.ranges[j] = part;
    }
    let mut visible = ClipRanges::default();
    for part in parts.as_slice().iter().copied() {
        if visible.count != 0 && part.left <= visible.ranges[visible.count - 1].right {
            let last = &mut visible.ranges[visible.count - 1];
            last.right = last.right.max(part.right);
        } else {
            visible.ranges[visible.count] = part;
            visible.count += 1;
        }
    }
    if !invert {
        return visible;
    }

    let mut gaps = ClipRanges::default();
    let mut left = left;
    for part in visible.as_slice().iter().copied() {
        if left < part.left {
            gaps.ranges[gaps.count] = SceneClip {
                left,
                right: part.left,
            };
            gaps.count += 1;
        }
        left = part.right;
    }
    if left < right {
        gaps.ranges[gaps.count] = SceneClip { left, right };
        gaps.count += 1;
    }
    gaps
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expect(
        windows: &[SceneClip; 4],
        enabled: u32,
        inside: u32,
        invert: bool,
        expected: &[SceneClip],
    ) {
        let ranges = clip_ranges(windows, enabled, inside, invert, 46, 66);
        assert_eq!(ranges.as_slice(), expected);
    }

    fn clips(values: &[(i16, i16)]) -> [SceneClip; 4] {
        let mut out = [SceneClip::default(); 4];
        for (slot, &(left, right)) in out.iter_mut().zip(values) {
            *slot = SceneClip { left, right };
        }
        out
    }

    fn r(left: i16, right: i16) -> SceneClip {
        SceneClip { left, right }
    }

    #[test]
    fn all_windows_enabled() {
        let windows = clips(&[(47, 49), (51, 53), (55, 57), (59, 61)]);
        expect(
            &windows,
            15,
            15,
            false,
            &[r(47, 49), r(51, 53), r(55, 57), r(59, 61)],
        );
        expect(
            &windows,
            15,
            15,
            true,
            &[r(46, 47), r(49, 51), r(53, 55), r(57, 59), r(61, 66)],
        );
        expect(&windows, 15, 14, false, &[r(46, 47), r(49, 66)]);

        let mixed = clips(&[(47, 51), (52, 55), (56, 60), (46, 63)]);
        expect(
            &mixed,
            15,
            7,
            false,
            &[r(47, 51), r(52, 55), r(56, 60), r(63, 66)],
        );
        let five = clips(&[(49, 51), (52, 55), (56, 60), (47, 63)]);
        expect(
            &five,
            15,
            7,
            false,
            &[r(46, 47), r(49, 51), r(52, 55), r(56, 60), r(63, 66)],
        );
    }

    #[test]
    fn single_window_modes() {
        let windows = clips(&[(50, 60)]);
        expect(&windows, 1, 0, false, &[r(46, 50), r(60, 66)]);
        expect(&windows, 1, 0, true, &[r(50, 60)]);
        expect(&windows, 1, 1, false, &[r(50, 60)]);
        expect(&windows, 1, 1, true, &[r(46, 50), r(60, 66)]);
    }

    #[test]
    fn union_then_complement() {
        let disjoint = clips(&[(50, 53), (56, 60)]);
        expect(&disjoint, 3, 3, false, &[r(50, 53), r(56, 60)]);
        expect(&disjoint, 3, 3, true, &[r(46, 50), r(53, 56), r(60, 66)]);
        expect(&disjoint, 3, 0, false, &[r(46, 66)]);
        expect(&disjoint, 3, 0, true, &[]);

        let overlap = clips(&[(50, 57), (55, 60)]);
        expect(&overlap, 3, 3, false, &[r(50, 60)]);
        expect(&overlap, 3, 3, true, &[r(46, 50), r(60, 66)]);
        expect(&overlap, 3, 0, false, &[r(46, 55), r(57, 66)]);
        expect(&overlap, 3, 0, true, &[r(55, 57)]);
    }

    #[test]
    fn all_windows_disabled() {
        let windows = clips(&[(50, 53), (56, 60)]);
        for inside in 0..16 {
            expect(&windows, 0, inside, false, &[]);
            expect(&windows, 0, inside, true, &[r(46, 66)]);
        }
    }

    #[test]
    fn empty_and_reversed_windows() {
        for window in [(55, 55), (55, 52)] {
            let windows = clips(&[window]);
            expect(&windows, 1, 0, false, &[r(46, 66)]);
            expect(&windows, 1, 0, true, &[]);
            expect(&windows, 1, 1, false, &[]);
            expect(&windows, 1, 1, true, &[r(46, 66)]);
        }
    }
}
