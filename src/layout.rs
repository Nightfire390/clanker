//! Screen layouts (v0.11): a tree of rows and columns whose leaves name panes.
//! The config declares it with `h.api.ui.layout{...}`; [`solve`] turns it into
//! rectangles for one frame. Sizes along a split's axis come from, in order:
//! fixed `cells`, a `percent` of the split, `auto` (the pane's natural size),
//! else a share of what is left by `fill` weight (default 1). `min`/`max`
//! clamp any of them. Hidden panes (and splits with nothing visible) take no
//! space.

use ratatui::layout::Rect;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dir {
    /// Children side by side (left to right).
    Row,
    /// Children stacked (top to bottom).
    Col,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SizeSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cells: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<u16>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u16>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutNode {
    /// Set for a split (`row` / `col`), with `children`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<Dir>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<LayoutNode>,
    /// Set for a leaf: the pane shown here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<String>,
    #[serde(default)]
    pub size: SizeSpec,
}

impl LayoutNode {
    pub fn leaf(id: &str, size: SizeSpec) -> Self {
        Self {
            pane: Some(id.to_string()),
            size,
            ..Self::default()
        }
    }

    pub fn split(dir: Dir, children: Vec<LayoutNode>, size: SizeSpec) -> Self {
        Self {
            split: Some(dir),
            children,
            size,
            ..Self::default()
        }
    }

    /// Every pane id in the tree, in order.
    pub fn panes(&self) -> Vec<String> {
        let mut out = vec![];
        self.collect(&mut out);
        out
    }

    fn collect(&self, out: &mut Vec<String>) {
        if let Some(p) = &self.pane {
            out.push(p.clone());
        }
        for c in &self.children {
            c.collect(out);
        }
    }

    /// The leaf showing `id`.
    pub fn find_mut(&mut self, id: &str) -> Option<&mut LayoutNode> {
        if self.pane.as_deref() == Some(id) {
            return Some(self);
        }
        self.children.iter_mut().find_map(|c| c.find_mut(id))
    }
}

/// The built-in layout (Clanker 0.10's screen): header, chats, input, footer.
pub fn default_tree() -> LayoutNode {
    LayoutNode::split(
        Dir::Col,
        vec![
            LayoutNode::leaf(
                "header",
                SizeSpec {
                    cells: Some(1),
                    ..SizeSpec::default()
                },
            ),
            LayoutNode::leaf(
                "chats",
                SizeSpec {
                    fill: Some(1),
                    min: Some(3),
                    ..SizeSpec::default()
                },
            ),
            LayoutNode::leaf(
                "input",
                SizeSpec {
                    auto: true,
                    ..SizeSpec::default()
                },
            ),
            LayoutNode::leaf(
                "footer",
                SizeSpec {
                    cells: Some(1),
                    ..SizeSpec::default()
                },
            ),
        ],
        SizeSpec::default(),
    )
}

/// One child's demand along the split axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Item {
    /// A fixed length (cells, percent or auto), before clamping.
    pub fixed: Option<u16>,
    pub weight: u16,
    pub min: u16,
    pub max: u16,
}

/// Lengths for `items` that add up to at most `total`.
pub fn distribute(items: &[Item], total: u16) -> Vec<u16> {
    let n = items.len();
    let mut len = vec![0u16; n];
    let mut flex = vec![];
    let mut used: u32 = 0;
    for (i, it) in items.iter().enumerate() {
        match it.fixed {
            Some(f) => {
                len[i] = f.clamp(it.min, it.max.max(it.min));
                used += len[i] as u32;
            }
            None => flex.push(i),
        }
    }
    let total32 = total as u32;
    // Fixed demands that do not fit shrink from the last one: first to their
    // minimum, then to nothing.
    if used > total32 {
        for floor in [true, false] {
            for i in (0..n).rev() {
                if used <= total32 {
                    break;
                }
                if items[i].fixed.is_none() {
                    continue;
                }
                let lo = if floor { items[i].min } else { 0 };
                let cut = (used - total32).min(len[i].saturating_sub(lo) as u32) as u16;
                len[i] -= cut;
                used -= cut as u32;
            }
        }
    }
    let mut rem = total32.saturating_sub(used);
    // Fill children share the rest by weight; those that would break their
    // min/max are pinned there and the rest is shared again.
    let mut active = flex;
    while !active.is_empty() {
        let w: u32 = active.iter().map(|&i| items[i].weight.max(1) as u32).sum();
        let share = |i: usize| rem * items[i].weight.max(1) as u32 / w;
        let low: Vec<usize> = active
            .iter()
            .copied()
            .filter(|&i| share(i) < items[i].min as u32)
            .collect();
        let pinned: Vec<(usize, u16)> = if !low.is_empty() {
            low.iter().map(|&i| (i, items[i].min)).collect()
        } else {
            active
                .iter()
                .copied()
                .filter(|&i| share(i) > items[i].max as u32)
                .map(|i| (i, items[i].max))
                .collect()
        };
        if pinned.is_empty() {
            let mut given = 0;
            for &i in &active {
                len[i] = share(i) as u16;
                given += share(i);
            }
            // Rounding leftovers go to the last fill child.
            if let Some(&last) = active.last() {
                len[last] += (rem - given) as u16;
            }
            break;
        }
        for (i, v) in pinned {
            let v = (v as u32).min(rem);
            len[i] = v as u16;
            rem -= v;
            active.retain(|&a| a != i);
        }
    }
    // Minimums of fill children may still overflow: cut from the end.
    let mut sum: u32 = len.iter().map(|&l| l as u32).sum();
    for i in (0..n).rev() {
        if sum <= total32 {
            break;
        }
        let cut = (sum - total32).min(len[i] as u32) as u16;
        len[i] -= cut;
        sum -= cut as u32;
    }
    len
}

/// Resolve `node` in `area`: `(pane id, rect)` for every visible leaf.
/// `visible(id)` hides panes; `auto(id, dir, cross)` is a pane's natural
/// length along `dir` when the other side is `cross` cells.
pub fn solve(
    node: &LayoutNode,
    area: Rect,
    visible: &dyn Fn(&str) -> bool,
    auto: &mut dyn FnMut(&str, Dir, u16) -> u16,
) -> Vec<(String, Rect)> {
    let mut out = vec![];
    solve_into(node, area, visible, auto, &mut out);
    out
}

fn is_visible(node: &LayoutNode, visible: &dyn Fn(&str) -> bool) -> bool {
    match &node.pane {
        Some(p) => visible(p),
        None => node.children.iter().any(|c| is_visible(c, visible)),
    }
}

fn solve_into(
    node: &LayoutNode,
    area: Rect,
    visible: &dyn Fn(&str) -> bool,
    auto: &mut dyn FnMut(&str, Dir, u16) -> u16,
    out: &mut Vec<(String, Rect)>,
) {
    if let Some(p) = &node.pane {
        if visible(p) {
            out.push((p.clone(), area));
        }
        return;
    }
    let Some(dir) = node.split else { return };
    let kids: Vec<&LayoutNode> = node
        .children
        .iter()
        .filter(|c| is_visible(c, visible))
        .collect();
    let (total, cross) = match dir {
        Dir::Col => (area.height, area.width),
        Dir::Row => (area.width, area.height),
    };
    let items: Vec<Item> = kids
        .iter()
        .map(|k| {
            let s = &k.size;
            let fixed = if let Some(c) = s.cells {
                Some(c)
            } else if let Some(p) = s.percent {
                Some(((total as u32 * p.min(100) as u32) / 100) as u16)
            } else if s.auto {
                Some(match &k.pane {
                    Some(id) => auto(id, dir, cross),
                    None => 1,
                })
            } else {
                None
            };
            Item {
                fixed,
                weight: s.fill.unwrap_or(1),
                min: s.min.unwrap_or(0),
                max: s.max.unwrap_or(u16::MAX),
            }
        })
        .collect();
    let lens = distribute(&items, total);
    let mut pos = 0u16;
    for (k, l) in kids.iter().zip(lens) {
        let r = match dir {
            Dir::Col => Rect {
                x: area.x,
                y: area.y + pos,
                width: area.width,
                height: l,
            },
            Dir::Row => Rect {
                x: area.x + pos,
                y: area.y,
                width: l,
                height: area.height,
            },
        };
        pos += l;
        solve_into(k, r, visible, auto, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn it(fixed: Option<u16>, weight: u16, min: u16, max: u16) -> Item {
        Item {
            fixed,
            weight,
            min,
            max,
        }
    }

    #[test]
    fn distribute_fixed_fill_and_clamps() {
        // header 1, fill, input 3, footer 1 in 24 rows: the fill gets 19.
        let v = distribute(
            &[
                it(Some(1), 1, 0, u16::MAX),
                it(None, 1, 3, u16::MAX),
                it(Some(3), 1, 0, u16::MAX),
                it(Some(1), 1, 0, u16::MAX),
            ],
            24,
        );
        assert_eq!(v, vec![1, 19, 3, 1]);
        // Weights 1:3 of 80 with rounding to the last.
        let v = distribute(&[it(None, 1, 0, u16::MAX), it(None, 3, 0, u16::MAX)], 81);
        assert_eq!(v, vec![20, 61]);
        // A max pins one fill child; the other takes the rest.
        let v = distribute(&[it(None, 1, 0, 10), it(None, 1, 0, u16::MAX)], 80);
        assert_eq!(v, vec![10, 70]);
        // A min wins over the share.
        let v = distribute(&[it(None, 1, 30, u16::MAX), it(None, 3, 0, u16::MAX)], 80);
        assert_eq!(v, vec![30, 50]);
        // Fixed demands that do not fit shrink from the end, to min first.
        let v = distribute(
            &[it(Some(10), 1, 0, u16::MAX), it(Some(10), 1, 4, u16::MAX)],
            12,
        );
        assert_eq!(v, vec![8, 4]);
        // Clamp a fixed size into min/max.
        let v = distribute(&[it(Some(50), 1, 0, 20), it(None, 1, 0, u16::MAX)], 80);
        assert_eq!(v, vec![20, 60]);
        // Nothing to fill: the rest stays empty.
        assert_eq!(distribute(&[it(Some(5), 1, 0, u16::MAX)], 10), vec![5]);
        // Too small for the minimums: cut from the end, never overflow.
        let v = distribute(&[it(None, 1, 6, u16::MAX), it(None, 1, 6, u16::MAX)], 8);
        assert_eq!(v.iter().sum::<u16>(), 8);
    }

    #[test]
    fn solve_tree_with_hidden_and_percent() {
        let side = LayoutNode::leaf(
            "side",
            SizeSpec {
                percent: Some(25),
                min: Some(10),
                ..SizeSpec::default()
            },
        );
        let tree = LayoutNode::split(
            Dir::Col,
            vec![
                LayoutNode::leaf(
                    "header",
                    SizeSpec {
                        cells: Some(1),
                        ..SizeSpec::default()
                    },
                ),
                LayoutNode::split(
                    Dir::Row,
                    vec![LayoutNode::leaf("chats", SizeSpec::default()), side.clone()],
                    SizeSpec::default(),
                ),
                LayoutNode::leaf(
                    "input",
                    SizeSpec {
                        auto: true,
                        ..SizeSpec::default()
                    },
                ),
            ],
            SizeSpec::default(),
        );
        let area = Rect::new(0, 0, 80, 24);
        let mut auto = |id: &str, d: Dir, cross: u16| {
            assert_eq!((id, d, cross), ("input", Dir::Col, 80));
            3
        };
        let r = solve(&tree, area, &|_| true, &mut auto);
        assert_eq!(
            r,
            vec![
                ("header".into(), Rect::new(0, 0, 80, 1)),
                ("chats".into(), Rect::new(0, 1, 60, 20)),
                ("side".into(), Rect::new(60, 1, 20, 20)),
                ("input".into(), Rect::new(0, 21, 80, 3)),
            ]
        );
        // Hidden: the sidebar's space goes to the chats; narrow: min wins.
        let r = solve(&tree, area, &|id| id != "side", &mut auto);
        assert_eq!(r[1], ("chats".into(), Rect::new(0, 1, 80, 20)));
        let r = solve(&tree, Rect::new(0, 0, 30, 24), &|_| true, &mut |_, _, _| 3);
        assert_eq!(r[2].1.width, 10);
        assert_eq!(r[1].1.width, 20);
        // A split with nothing visible takes no space.
        let r = solve(&tree, area, &|id| id != "side" && id != "chats", &mut auto);
        assert_eq!(r[1], ("input".into(), Rect::new(0, 1, 80, 3)));
        assert_eq!(
            default_tree().panes(),
            vec!["header", "chats", "input", "footer"]
        );
    }
}
