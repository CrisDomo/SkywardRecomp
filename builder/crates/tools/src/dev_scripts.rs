//! Helpers of the dev shell scripts that used to carry inline Python: the exploration input walks (they must give the same
//! sequence for the same SEED as Python's `random`, so older runs stay reproducible) and the menu focus sweep's events.

/// CPython's `random.Random(int seed)`: MT19937 seeded with `init_by_array`, plus `random()` / `getrandbits` / `choice` /
/// `randint` as CPython 3 implements them (rejection sampling in `_randbelow`).
struct PyRandom {
    mt: [u32; 624],
    idx: usize,
}

impl PyRandom {
    fn new(seed: u64) -> PyRandom {
        let key: Vec<u32> = if seed == 0 {
            vec![0]
        } else {
            let mut k = Vec::new();
            let mut s = seed;
            while s > 0 {
                k.push(s as u32);
                s >>= 32;
            }
            k
        };
        let mut r = PyRandom { mt: [0; 624], idx: 624 };
        r.init_genrand(19650218);
        let (mut i, mut j) = (1usize, 0usize);
        for _ in 0..624.max(key.len()) {
            let prev = r.mt[i - 1] ^ (r.mt[i - 1] >> 30);
            r.mt[i] = (r.mt[i] ^ prev.wrapping_mul(1664525)).wrapping_add(key[j]).wrapping_add(j as u32);
            i += 1;
            j += 1;
            if i >= 624 {
                r.mt[0] = r.mt[623];
                i = 1;
            }
            if j >= key.len() {
                j = 0;
            }
        }
        for _ in 0..623 {
            let prev = r.mt[i - 1] ^ (r.mt[i - 1] >> 30);
            r.mt[i] = (r.mt[i] ^ prev.wrapping_mul(1566083941)).wrapping_sub(i as u32);
            i += 1;
            if i >= 624 {
                r.mt[0] = r.mt[623];
                i = 1;
            }
        }
        r.mt[0] = 0x8000_0000;
        r
    }
    fn init_genrand(&mut self, s: u32) {
        self.mt[0] = s;
        for i in 1..624 {
            self.mt[i] = 1812433253u32.wrapping_mul(self.mt[i - 1] ^ (self.mt[i - 1] >> 30)).wrapping_add(i as u32);
        }
    }
    fn next_u32(&mut self) -> u32 {
        if self.idx >= 624 {
            for k in 0..624 {
                let y = (self.mt[k] & 0x8000_0000) | (self.mt[(k + 1) % 624] & 0x7fff_ffff);
                self.mt[k] = self.mt[(k + 397) % 624] ^ (y >> 1) ^ if y & 1 != 0 { 0x9908_b0df } else { 0 };
            }
            self.idx = 0;
        }
        let mut y = self.mt[self.idx];
        self.idx += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^ (y >> 18)
    }
    /// `random.random()`
    fn random(&mut self) -> f64 {
        let (a, b) = ((self.next_u32() >> 5) as f64, (self.next_u32() >> 6) as f64);
        (a * 67108864.0 + b) / 9007199254740992.0
    }
    /// `_randbelow(n)` for 0 < n <= 2**32
    fn below(&mut self, n: u64) -> u64 {
        let k = 64 - n.leading_zeros();
        loop {
            let r = (self.next_u32() >> (32 - k.min(32))) as u64;
            if r < n {
                return r;
            }
        }
    }
    fn choice<'a, T>(&mut self, seq: &'a [T]) -> &'a T {
        &seq[self.below(seq.len() as u64) as usize]
    }
    fn randint(&mut self, a: u64, b: u64) -> u64 {
        a + self.below(b - a + 1)
    }
}

fn env_num(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// `explore-input` (the deterministic exploration script) and `explore-far` (the long-stride walk that leaves the starting
/// screen): the LARECOMP_INPUT string on stdout.
pub fn explore(far: bool) -> Result<(), String> {
    let mut r = PyRandom::new(env_num("SEED", if far { 1 } else { 7 }));
    let start = "400:A:6,520:A:6,900:ZL:8,900:ZR:8,1300:A:6,1600:A:6,1900:A:6,2200:A:6";
    let dirs = ["STICK_LEFT", "STICK_DOWN", "STICK_RIGHT", "STICK_UP"];
    let mut s = start.to_string();
    let mut f: u64 = if far { 3200 } else { 2500 };
    let steps = env_num("STEPS", if far { 80 } else { 60 });
    let mut d = if far { *r.choice(&dirs) } else { "" };
    for _ in 0..steps {
        if far {
            if r.random() < 0.6 {
                d = r.choice(&dirs);
            }
            let n = r.randint(150, 500);
            s += &format!(",{f}:{d}:{n}");
            f += n;
            if r.random() < 0.4 {
                s += &format!(",{f}:A:6");
                f += 30;
            }
            if r.random() < 0.3 {
                s += &format!(",{f}:B:6");
                f += 30;
            }
        } else {
            let d = *r.choice(&dirs);
            let n = r.randint(60, 240);
            s += &format!(",{f}:{d}:{n}");
            f += n;
            if r.random() < 0.3 {
                s += &format!(",{f}:A:6");
                f += 20;
            }
            if r.random() < 0.2 {
                s += &format!(",{f}:B:6");
                f += 20;
            }
        }
    }
    println!("{s}");
    Ok(())
}

/// The settings menu cursor sweep's host input events: "<last frame + 30> <events>".
pub fn menu_focus(args: &[String]) -> Result<(), String> {
    let n: i64 = args.first().and_then(|v| v.parse().ok()).ok_or("usage: skytools menu-focus-events N STEPS")?;
    let steps: i64 = args.get(1).and_then(|v| v.parse().ok()).ok_or("usage: skytools menu-focus-events N STEPS")?;
    let (mut ev, mut f, mut cur): (Vec<String>, i64, i64) = (Vec::new(), 2600, 0);
    let _ = cur;
    let press = |ev: &mut Vec<String>, f: &mut i64, btn: &str, frames: i64, gap: i64| {
        ev.push(format!("{}:sdlpad:{btn}:{frames}", *f));
        *f += frames + gap;
    };
    ev.push(format!("{f}:sdlpad:back:30"));
    ev.push(format!("{}:sdlpad:start:10", f + 5));
    f += 80; // open the menu (Video)
    press(&mut ev, &mut f, "dpad_down", 2, 20);
    press(&mut ev, &mut f, "dpad_up", 2, 20); // (first Down after opening; Up back to the nav rail)
                                              // every page: Down through every row past the bottom, then Up through every row past the top (onto the rail)
    for t in 0..n {
        if t > 0 {
            press(&mut ev, &mut f, "rshoulder", 2, 12);
        }
        for _ in 0..steps {
            press(&mut ev, &mut f, "dpad_down", 2, 10);
        }
        for _ in 0..steps {
            press(&mut ev, &mut f, "dpad_up", 2, 10);
        }
    }
    cur = n - 1;
    let mut case = 0;
    for d in [1i64, -1] {
        for k in 1..n {
            for s in 0..n {
                // to tab s (the shorter way round)
                let r = (s - cur).rem_euclid(n);
                let (count, btn) = if r <= n / 2 { (r, "rshoulder") } else { (n - r, "lshoulder") };
                for _ in 0..count {
                    press(&mut ev, &mut f, btn, 2, 10);
                }
                if case % 2 == 0 {
                    // deep in the page it leaves
                    press(&mut ev, &mut f, "dpad_down", 2, 10);
                    ev.push(format!("{f}:sdlpad:dpad_down:100"));
                    f += 115;
                }
                for _ in 0..k {
                    press(&mut ev, &mut f, if d > 0 { "rshoulder" } else { "lshoulder" }, 2, 10);
                }
                press(&mut ev, &mut f, "dpad_down", 2, 20);
                press(&mut ev, &mut f, "dpad_up", 2, 20);
                cur = (s + d * k).rem_euclid(n);
                case += 1;
            }
        }
    }
    ev.push(format!("{f}:sdlpad:guide:2"));
    f += 60; // close (Home)
    ev.push(format!("{f}:sdlpad:guide:2"));
    f += 60; // open again
    press(&mut ev, &mut f, "dpad_down", 2, 30);
    println!("{} {}", f + 30, ev.join(","));
    Ok(())
}
