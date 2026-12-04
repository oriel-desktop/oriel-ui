/// Shelf packing: rectangles go into horizontal strips; a new strip opens when
/// no existing one is tall enough (without wasting more than half its height).
pub struct ShelfAllocator {
    width: u32,
    height: u32,
    shelves: Vec<Shelf>,
    next_y: u32,
}

struct Shelf {
    y: u32,
    height: u32,
    next_x: u32,
}

impl ShelfAllocator {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            shelves: Vec::new(),
            next_y: 0,
        }
    }

    pub fn allocate(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        if w > self.width || h > self.height {
            return None;
        }
        let fits =
            |s: &Shelf| s.height >= h && s.height <= h + h / 2 + 2 && s.next_x + w <= self.width;
        if let Some(s) = self
            .shelves
            .iter_mut()
            .filter(|s| fits(s))
            .min_by_key(|s| s.height)
        {
            let x = s.next_x;
            s.next_x += w;
            return Some((x, s.y));
        }
        if self.next_y + h > self.height {
            return None;
        }
        let y = self.next_y;
        self.next_y += h;
        self.shelves.push(Shelf {
            y,
            height: h,
            next_x: w,
        });
        Some((0, y))
    }
}

/// The pages of one atlas: as many as have been needed, up to `max`, each
/// a square `size` a side, with the frame its glyphs were last drawn in.
pub struct Pages {
    pages: Vec<(ShelfAllocator, u64)>,
    max: usize,
    size: u32,
}

/// Where room was found: the page, and the place in it. `evicted` says
/// the page was cleared to make it, so what was in it is there no more.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub page: u8,
    pub x: u32,
    pub y: u32,
    pub evicted: bool,
}

impl Pages {
    pub fn new(max: usize, size: u32) -> Self {
        Self {
            pages: Vec::new(),
            max,
            size,
        }
    }

    /// A glyph of `page` is drawn in frame `now`.
    pub fn touch(&mut self, page: u8, now: u64) {
        if let Some(p) = self.pages.get_mut(page as usize) {
            p.1 = now;
        }
    }

    /// Room for `w` × `h` (no bigger than a page), drawn in frame `now`:
    /// in a page there is, else in another, else, when there are as many
    /// as there may be, in the one longest undrawn, cleared. A page drawn
    /// from in this very frame is never cleared, since what was painted
    /// already names places in it: `None` when that leaves none.
    pub fn allocate(&mut self, w: u32, h: u32, now: u64) -> Option<Place> {
        for (i, (shelves, used)) in self.pages.iter_mut().enumerate() {
            if let Some((x, y)) = shelves.allocate(w, h) {
                *used = now;
                return Some(Place {
                    page: i as u8,
                    x,
                    y,
                    evicted: false,
                });
            }
        }
        let fresh = ShelfAllocator::new(self.size, self.size);
        let (page, evicted) = if self.pages.len() < self.max {
            self.pages.push((fresh, now));
            (self.pages.len() - 1, false)
        } else {
            let (oldest, _) = self
                .pages
                .iter()
                .enumerate()
                .filter(|(_, p)| p.1 < now)
                .min_by_key(|(_, p)| p.1)?;
            self.pages[oldest] = (fresh, now);
            (oldest, true)
        };
        let (x, y) = self.pages[page].0.allocate(w, h)?;
        Some(Place {
            page: page as u8,
            x,
            y,
            evicted,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_are_added_then_the_longest_undrawn_cleared() {
        let mut p = Pages::new(2, 16);
        let at = |p: &mut Pages, now| p.allocate(16, 16, now).map(|a| (a.page, a.evicted));
        assert_eq!(at(&mut p, 1), Some((0, false)));
        assert_eq!(at(&mut p, 1), Some((1, false)));
        // Both were drawn from in this frame: neither can go.
        assert_eq!(at(&mut p, 1), None);
        // In the next, the one not drawn from since goes.
        p.touch(0, 2);
        assert_eq!(at(&mut p, 2), Some((1, true)));
        assert_eq!(at(&mut p, 2), None);
        assert_eq!(at(&mut p, 3), Some((0, true)));
    }

    #[test]
    fn packs_without_overlap() {
        let mut a = ShelfAllocator::new(64, 64);
        let mut rects = Vec::new();
        while let Some((x, y)) = a.allocate(10, 12) {
            rects.push((x, y));
        }
        assert_eq!(rects.len(), 6 * 5);
        for (i, r) in rects.iter().enumerate() {
            for s in &rects[i + 1..] {
                let overlap = r.0 < s.0 + 10 && s.0 < r.0 + 10 && r.1 < s.1 + 12 && s.1 < r.1 + 12;
                assert!(!overlap);
            }
        }
        assert!(a.allocate(65, 1).is_none());
    }
}
