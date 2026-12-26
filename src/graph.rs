use std::collections::VecDeque;

const FREE: u8 = 0;
const KEEP: u8 = 1;
const ROOT: u8 = 8;
const NONE: u8 = 9;

pub const STEPS: [(i32, i32); 4] = [(1, 0), (0, 1), (1, 1), (-1, 1)];

struct Flow {
    off: [isize; 8],
    left: Vec<[i32; 8]>,
    term: Vec<i32>,
    tree: Vec<u8>,
    parent: Vec<u8>,
    seen: Vec<u32>,
    far: Vec<u32>,
    active: VecDeque<usize>,
    queued: Vec<bool>,
    lost: VecDeque<usize>,
    now: u32,
}

pub fn split(w: usize, h: usize, term: &[i32], link: &[[i32; 4]]) -> Vec<bool> {
    let wide = w + 2;
    let count = wide * (h + 2);
    let at = |x: usize, y: usize| (y + 1) * wide + x + 1;
    let line = wide as isize;
    let mut flow = Flow {
        off: [1, -1, line, -line, line + 1, -line - 1, line - 1, 1 - line],
        left: vec![[0; 8]; count],
        term: vec![0; count],
        tree: vec![FREE; count],
        parent: vec![NONE; count],
        seen: vec![0; count],
        far: vec![0; count],
        active: VecDeque::new(),
        queued: vec![false; count],
        lost: VecDeque::new(),
        now: 0,
    };
    for y in 0..h {
        for x in 0..w {
            let p = at(x, y);
            for (d, (dx, dy)) in STEPS.into_iter().enumerate() {
                let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                    let c = link[y * w + x][d];
                    flow.left[p][d * 2] = c;
                    flow.left[at(nx as usize, ny as usize)][d * 2 + 1] = c;
                }
            }
            flow.term[p] = term[y * w + x];
            if flow.term[p] != 0 {
                flow.tree[p] = if flow.term[p] > 0 { KEEP } else { KEEP + 1 };
                (flow.parent[p], flow.far[p]) = (ROOT, 1);
                flow.wake(p);
            }
        }
    }
    flow.run();
    (0..w * h).map(|i| flow.tree[at(i % w, i / w)] == KEEP).collect()
}

impl Flow {
    fn wake(&mut self, p: usize) {
        if !std::mem::replace(&mut self.queued[p], true) {
            self.active.push_back(p);
        }
    }

    fn near(&self, p: usize, d: usize) -> usize {
        p.wrapping_add_signed(self.off[d])
    }

    fn room(&self, p: usize, d: usize, tree: u8) -> i32 {
        if tree == KEEP { self.left[p][d] } else { self.left[self.near(p, d)][d ^ 1] }
    }

    fn run(&mut self) {
        while let Some(&p) = self.active.front() {
            let mut met = None;
            if self.tree[p] != FREE {
                for d in 0..8 {
                    let q = self.near(p, d);
                    if self.room(p, d, self.tree[p]) == 0 {
                        continue;
                    }
                    if self.tree[q] == FREE {
                        (self.tree[q], self.parent[q], self.seen[q], self.far[q]) = (self.tree[p], (d ^ 1) as u8, self.seen[p], self.far[p] + 1);
                        self.wake(q);
                    } else if self.tree[q] != self.tree[p] {
                        met = Some(if self.tree[p] == KEEP { (p, d) } else { (q, d ^ 1) });
                        break;
                    } else if self.seen[q] <= self.seen[p] && self.far[q] > self.far[p] {
                        (self.parent[q], self.seen[q], self.far[q]) = ((d ^ 1) as u8, self.seen[p], self.far[p] + 1);
                    }
                }
            }
            let Some((from, d)) = met else {
                self.active.pop_front();
                self.queued[p] = false;
                continue;
            };
            self.now += 1;
            self.push(from, d);
            while let Some(p) = self.lost.pop_front() {
                self.adopt(p);
            }
        }
    }

    fn push(&mut self, from: usize, d: usize) {
        let to = self.near(from, d);
        let mut most = self.left[from][d];
        let mut p = from;
        while self.parent[p] != ROOT {
            let up = self.parent[p] as usize;
            p = self.near(p, up);
            most = most.min(self.left[p][up ^ 1]);
        }
        most = most.min(self.term[p]);
        p = to;
        while self.parent[p] != ROOT {
            let up = self.parent[p] as usize;
            most = most.min(self.left[p][up]);
            p = self.near(p, up);
        }
        most = most.min(-self.term[p]);

        self.left[from][d] -= most;
        self.left[to][d ^ 1] += most;
        for (start, sign) in [(from, 1), (to, -1)] {
            p = start;
            while self.parent[p] != ROOT {
                let up = self.parent[p] as usize;
                let q = self.near(p, up);
                let (a, b, way) = if sign > 0 { (q, p, up ^ 1) } else { (p, q, up) };
                self.left[a][way] -= most;
                self.left[b][way ^ 1] += most;
                if self.left[a][way] == 0 {
                    self.parent[p] = NONE;
                    self.lost.push_front(p);
                }
                p = q;
            }
            self.term[p] -= most * sign;
            if self.term[p] == 0 {
                self.parent[p] = NONE;
                self.lost.push_front(p);
            }
        }
    }

    fn depth(&mut self, start: usize) -> Option<u32> {
        let (mut p, mut steps) = (start, 0);
        let total = loop {
            if self.seen[p] == self.now {
                break steps + self.far[p];
            }
            match self.parent[p] {
                NONE => return None,
                ROOT => {
                    (self.seen[p], self.far[p]) = (self.now, 1);
                    break steps + 1;
                }
                up => p = self.near(p, up as usize),
            }
            steps += 1;
        };
        let (mut p, mut far) = (start, total);
        while self.seen[p] != self.now {
            (self.seen[p], self.far[p]) = (self.now, far);
            p = self.near(p, self.parent[p] as usize);
            far -= 1;
        }
        Some(total)
    }

    fn adopt(&mut self, p: usize) {
        let tree = self.tree[p];
        let mut best: Option<(u32, usize)> = None;
        for d in 0..8 {
            let q = self.near(p, d);
            if self.tree[q] == tree && self.room(q, d ^ 1, tree) > 0 {
                if let Some(far) = self.depth(q).filter(|far| best.is_none_or(|b| *far < b.0)) {
                    best = Some((far, d));
                }
            }
        }
        if let Some((far, d)) = best {
            (self.parent[p], self.seen[p], self.far[p]) = (d as u8, self.now, far + 1);
            return;
        }
        for d in 0..8 {
            let q = self.near(p, d);
            if self.tree[q] != tree {
                continue;
            }
            if self.room(q, d ^ 1, tree) > 0 {
                self.wake(q);
            }
            if self.parent[q] == (d ^ 1) as u8 {
                self.parent[q] = NONE;
                self.lost.push_back(q);
            }
        }
        self.tree[p] = FREE;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slow(w: usize, h: usize, term: &[i32], link: &[[i32; 4]]) -> i64 {
        let n = w * h;
        let mut cap = vec![vec![0i64; n + 2]; n + 2];
        for i in 0..n {
            cap[n][i] = term[i].max(0) as i64;
            cap[i][n + 1] = (-term[i]).max(0) as i64;
            for (d, (dx, dy)) in STEPS.into_iter().enumerate() {
                let (x, y) = ((i % w) as i32 + dx, (i / w) as i32 + dy);
                if x >= 0 && x < w as i32 && y < h as i32 {
                    let j = y as usize * w + x as usize;
                    (cap[i][j], cap[j][i]) = (link[i][d] as i64, link[i][d] as i64);
                }
            }
        }
        let mut total = 0;
        loop {
            let mut from = vec![usize::MAX; n + 2];
            let mut queue = VecDeque::from([n]);
            from[n] = n;
            while let Some(i) = queue.pop_front() {
                for j in 0..n + 2 {
                    if from[j] == usize::MAX && cap[i][j] > 0 {
                        from[j] = i;
                        queue.push_back(j);
                    }
                }
            }
            if from[n + 1] == usize::MAX {
                return total;
            }
            let mut most = i64::MAX;
            let mut j = n + 1;
            while j != n {
                most = most.min(cap[from[j]][j]);
                j = from[j];
            }
            j = n + 1;
            while j != n {
                cap[from[j]][j] -= most;
                cap[j][from[j]] += most;
                j = from[j];
            }
            total += most;
        }
    }

    #[test]
    fn cut_is_the_smallest() {
        let mut seed = 7u32;
        let mut next = |n: i32| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as i32 % n
        };
        for round in 0..400 {
            let (w, h) = (1 + next(6) as usize, 1 + next(6) as usize);
            let term: Vec<i32> = (0..w * h).map(|_| next(41) - 20).collect();
            let link: Vec<[i32; 4]> = (0..w * h).map(|_| std::array::from_fn(|_| next(12))).collect();
            let kept = split(w, h, &term, &link);
            let mut cost = 0i64;
            for i in 0..w * h {
                cost += if kept[i] { (-term[i]).max(0) } else { term[i].max(0) } as i64;
                for (d, (dx, dy)) in STEPS.into_iter().enumerate() {
                    let (x, y) = ((i % w) as i32 + dx, (i / w) as i32 + dy);
                    if x >= 0 && x < w as i32 && y < h as i32 && kept[i] != kept[y as usize * w + x as usize] {
                        cost += link[i][d] as i64;
                    }
                }
            }
            assert_eq!(cost, slow(w, h, &term, &link), "{round}: {w}x{h}");
        }
    }
}
