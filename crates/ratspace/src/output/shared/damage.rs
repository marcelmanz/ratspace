//! Keep sparse changes separate. The enclosing box remains valid for older viewers.
use anyhow::{Result, ensure};
use smithay::utils::{Physical, Rectangle};

const LIMIT: usize = 8;
type Rect = Rectangle<i32, Physical>;

pub(super) struct Damage {
    pub bounds: [i32; 4],
    pub regions: Vec<[i32; 4]>,
}

impl Damage {
    pub fn from_rects(rects: &[Rect]) -> Option<Self> {
        let bounds = rects.iter().copied().reduce(Rectangle::merge)?;
        let pack = |r: &Rect| [r.loc.x, r.loc.y, r.size.w, r.size.h];
        let mut damage = Self {
            bounds: pack(&bounds),
            regions: Vec::new(),
        };
        if (2..=LIMIT).contains(&rects.len()) {
            let area = |r: &Rect| i64::from(r.size.w) * i64::from(r.size.h);
            let pixels = rects.iter().map(area).sum::<i64>();
            // Small or nearly contiguous updates are cheaper as one copy.
            if area(&bounds) - pixels >= 4096 && pixels * 4 <= area(&bounds) * 3 {
                damage.regions = rects.iter().map(pack).collect();
            }
        }
        Some(damage)
    }
}

pub(super) fn validate(size: (i32, i32), regions: &[[i32; 4]]) -> Result<()> {
    ensure!((1..=LIMIT).contains(&regions.len()), "invalid damage count");
    let mut total = 0i64;
    for &rect in regions {
        super::check_damage(size, rect)?;
        total += i64::from(rect[2]) * i64::from(rect[3]);
    }
    ensure!(
        total <= i64::from(size.0) * i64::from(size.1),
        "excessive frame damage"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_split_sparse_frames() {
        let a = Rect::new((0, 0).into(), (10, 10).into());
        let b = Rect::new((3190, 1990).into(), (10, 10).into());
        let d = Damage::from_rects(&[a, b]).unwrap();
        assert_eq!(d.bounds, [0, 0, 3200, 2000]);
        assert_eq!(d.regions, [[0, 0, 10, 10], [3190, 1990, 10, 10]]);
        assert!(Damage::from_rects(&[a, a]).unwrap().regions.is_empty());
        assert!(
            Damage::from_rects(&[a; LIMIT + 1])
                .unwrap()
                .regions
                .is_empty()
        );
        assert!(validate((10, 10), &[[0, 0, 10, 10]; 2]).is_err());
    }
}
