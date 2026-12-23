//! Runs the game code's compilers side by side: one thread per compiler takes the costliest unit left, starts it, waits
//! for it and checks its object, so a finished compiler is followed by the next at once and no thread waits for
//! another's hashing. What a unit is and how it is compiled is the owner's ([`Work`]).

use std::collections::{BinaryHeap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The owner's side; called from the pool's threads, several at once, never two at a time for one unit.
pub trait Work: Send + Sync + 'static {
    /// Whether the unit's object is there and good; `None`: its source can't be read.
    fn check(&self, unit: usize) -> Option<bool>;
    /// Starts its compiler.
    fn start(&self, unit: usize) -> Option<isize>;
    /// The compiler's exit code once it has ended.
    fn poll(&self, proc: isize) -> Option<i32>;
    fn stop(&self, proc: isize);
    /// Checks and stores the finished object.
    fn keep(&self, unit: usize) -> Result<(), String>;
    fn no_memory(&self, unit: usize, code: i32) -> bool;
    /// Told that from now on only `jobs` run at a time.
    fn fewer(&self, unit: usize, jobs: usize);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Compile,
    /// Compiled even when its object is good.
    Always,
    /// Its object is known to be good.
    Reuse,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Failure {
    NoSource(usize),
    NoStart(usize),
    Failed(usize, i32),
    NotKept(usize, String),
}

#[derive(Clone, Default, Debug)]
pub struct Status {
    pub done_bytes: u64,
    pub left: usize,
    pub reused: usize,
    pub compiled: usize,
    /// The first one; nothing more starts after it.
    pub failure: Option<Failure>,
}

struct Unit {
    kind: Kind,
    mem: u64,
    bytes: u64,
}

struct State {
    units: Vec<Unit>,
    /// Not taken yet: the costliest first, of equals the earliest.
    waiting: BinaryHeap<(u64, std::cmp::Reverse<usize>)>,
    /// Compiles that ran out of memory next to others.
    retry: Vec<usize>,
    /// Units taken by a thread (being checked, waiting for memory or compiling), and how many may be.
    taken: usize,
    jobs: usize,
    /// Compiling: the unit and whether it ran next to another one.
    running: Vec<(usize, bool)>,
    mem_used: u64,
    /// Units waiting for memory, in turn: a small one doesn't overtake a big one for ever.
    mem_turn: VecDeque<usize>,
    stop: bool,
    status: Status,
}

struct Shared<W> {
    work: W,
    mem_budget: u64,
    state: Mutex<State>,
    /// Something the threads wait for changed.
    news: Condvar,
    /// A failure, or the last unit is done.
    settled: Condvar,
}

/// Ends its compilers when dropped.
pub struct Pool<W: Work> {
    shared: Arc<Shared<W>>,
    threads: Vec<JoinHandle<()>>,
}

impl<W: Work> Pool<W> {
    /// `mem_budget` 0: no limit. `None`: no thread could be started.
    pub fn new(work: W, jobs: usize, mem_budget: u64) -> Option<Self> {
        let jobs = jobs.clamp(1, 64);
        let state = State {
            units: Vec::new(),
            waiting: BinaryHeap::new(),
            retry: Vec::new(),
            taken: 0,
            jobs,
            running: Vec::new(),
            mem_used: 0,
            mem_turn: VecDeque::new(),
            stop: false,
            status: Status::default(),
        };
        let shared = Arc::new(Shared {
            work,
            mem_budget,
            state: Mutex::new(state),
            news: Condvar::new(),
            settled: Condvar::new(),
        });
        let threads: Vec<_> = (0..jobs)
            .map_while(|_| {
                let shared = Arc::clone(&shared);
                std::thread::Builder::new().name("compile".into()).spawn(move || shared.run()).ok()
            })
            .collect();
        (!threads.is_empty()).then_some(Pool { shared, threads })
    }

    /// Adds the next unit (they are numbered from 0). `cost`: the higher, the earlier; `mem`: what its compiler needs.
    pub fn add(&self, kind: Kind, cost: u64, mem: u64, bytes: u64) {
        let mut s = self.shared.lock();
        let unit = s.units.len();
        s.units.push(Unit { kind, mem, bytes });
        s.status.left += 1;
        if kind == Kind::Reuse {
            return s.done(unit, true);
        }
        s.waiting.push((cost, std::cmp::Reverse(unit)));
        drop(s);
        self.shared.news.notify_all();
    }

    /// How it stands after `time`, or as soon as something failed or every unit is done.
    pub fn wait(&self, time: Duration) -> Status {
        let s = self.shared.lock();
        let (s, _) = self
            .shared
            .settled
            .wait_timeout_while(s, time, |s| s.status.failure.is_none() && s.status.left > 0)
            .unwrap_or_else(|e| e.into_inner());
        s.status.clone()
    }
}

impl<W: Work> Drop for Pool<W> {
    fn drop(&mut self) {
        self.shared.lock().stop = true;
        self.shared.news.notify_all();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

impl State {
    fn done(&mut self, unit: usize, reused: bool) {
        self.status.done_bytes += self.units[unit].bytes;
        self.status.left -= 1;
        *if reused { &mut self.status.reused } else { &mut self.status.compiled } += 1;
    }
    fn halted(&self) -> bool {
        self.stop || self.status.failure.is_some()
    }
    fn fail(&mut self, failure: Failure) {
        if !self.halted() {
            self.status.failure = Some(failure); // (what the others then die of is a consequence)
        }
    }
}

impl<W: Work> Shared<W> {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn sleep<'a>(&self, s: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        self.news.wait(s).unwrap_or_else(|e| e.into_inner())
    }

    fn run(&self) {
        let mut s = self.lock();
        while !s.halted() {
            let next = if s.taken >= s.jobs {
                None
            } else if let Some(unit) = s.retry.pop() {
                Some((unit, true))
            } else {
                s.waiting.pop().map(|(_, unit)| (unit.0, false))
            };
            let Some((unit, again)) = next else {
                s = self.sleep(s);
                continue;
            };
            s.taken += 1;
            drop(s);
            let result = self.unit(unit, again);
            s = self.lock();
            s.taken -= 1;
            if let Err(failure) = result {
                s.fail(failure);
            }
            self.news.notify_all();
            if s.status.failure.is_some() || s.status.left == 0 {
                self.settled.notify_all();
            }
        }
    }

    fn unit(&self, unit: usize, again: bool) -> Result<(), Failure> {
        if !again {
            let good = self.work.check(unit).ok_or(Failure::NoSource(unit))?;
            let mut s = self.lock();
            if good && s.units[unit].kind != Kind::Always {
                s.done(unit, true);
                return Ok(());
            }
        }
        // room in memory, in turn (one alone always may)
        let mut s = self.lock();
        let mem = s.units[unit].mem;
        s.mem_turn.push_back(unit);
        loop {
            if s.halted() {
                return Ok(());
            }
            let fits = s.running.is_empty() || self.mem_budget == 0 || s.mem_used + mem <= self.mem_budget;
            if fits && s.mem_turn.front() == Some(&unit) {
                break;
            }
            s = self.sleep(s);
        }
        s.mem_turn.pop_front();
        let alone = s.running.is_empty();
        s.running.iter_mut().for_each(|r| r.1 = true);
        s.running.push((unit, !alone));
        s.mem_used += mem;
        drop(s);
        self.news.notify_all();

        let code = self.compile(unit);
        let mut s = self.lock();
        let were = s.running.len();
        let at = s.running.iter().position(|r| r.0 == unit).expect("this thread's unit");
        let (_, shared) = s.running.swap_remove(at);
        s.mem_used -= mem;
        drop(s);
        self.news.notify_all();
        match code? {
            None => Ok(()),
            Some(0) => {
                self.work.keep(unit).map_err(|why| Failure::NotKept(unit, why))?;
                self.lock().done(unit, false);
                Ok(())
            }
            Some(code) => {
                let no_memory = self.work.no_memory(unit, code);
                let mut s = self.lock();
                if !no_memory || !(shared || s.jobs > 1) {
                    return Err(Failure::Failed(unit, code));
                }
                // not a fault of this file: too many compilers for this machine's memory. Fewer at a time, this one again.
                if s.jobs > 1 {
                    s.jobs = (were / 2).clamp(1, s.jobs - 1);
                    self.work.fewer(unit, s.jobs);
                }
                s.retry.push(unit);
                Ok(())
            }
        }
    }

    /// The compiler's exit code; `None` when the pool was halted meanwhile.
    fn compile(&self, unit: usize) -> Result<Option<i32>, Failure> {
        let proc = self.work.start(unit).ok_or(Failure::NoStart(unit))?;
        let started = Instant::now();
        loop {
            if let Some(code) = self.work.poll(proc) {
                return Ok(Some(code));
            }
            let s = self.lock();
            if s.halted() {
                drop(s);
                self.work.stop(proc);
                return Ok(None);
            }
            drop(s);
            // (a hundredth of what it has run so far: a long one isn't asked about a thousand times a second)
            std::thread::sleep((started.elapsed() / 100).clamp(Duration::from_millis(1), Duration::from_millis(10)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    /// Compilers that only take time.
    #[derive(Default)]
    struct Fake {
        log: Mutex<Vec<String>>,
        procs: Mutex<HashMap<isize, (usize, Instant)>>,
        next: AtomicUsize,
        most: AtomicUsize,
        good: Vec<usize>,
        fails: Vec<usize>,
        no_source: Option<usize>,
        bad_object: Option<usize>,
        /// This many compiles run out of memory first.
        hungry: AtomicUsize,
        ms: u64,
    }
    impl Work for Arc<Fake> {
        fn check(&self, unit: usize) -> Option<bool> {
            (self.no_source != Some(unit)).then(|| self.good.contains(&unit))
        }
        fn start(&self, unit: usize) -> Option<isize> {
            let mut p = self.procs.lock().unwrap();
            let id = self.next.fetch_add(1, SeqCst) as isize + 1;
            p.insert(id, (unit, Instant::now()));
            self.most.fetch_max(p.len(), SeqCst);
            self.log.lock().unwrap().push(format!("start {unit}"));
            Some(id)
        }
        fn poll(&self, proc: isize) -> Option<i32> {
            let mut p = self.procs.lock().unwrap();
            let (unit, since) = p[&proc];
            if since.elapsed() < Duration::from_millis(self.ms) {
                return None;
            }
            p.remove(&proc);
            if self.hungry.try_update(SeqCst, SeqCst, |n| n.checked_sub(1)).is_ok() {
                return Some(9);
            }
            Some(if self.fails.contains(&unit) { 7 } else { 0 })
        }
        fn stop(&self, proc: isize) {
            self.procs.lock().unwrap().remove(&proc).expect("a running one");
            self.log.lock().unwrap().push("stop".into());
        }
        fn keep(&self, unit: usize) -> Result<(), String> {
            if self.bad_object == Some(unit) {
                Err("empty".into())
            } else {
                Ok(())
            }
        }
        fn no_memory(&self, _: usize, code: i32) -> bool {
            code == 9
        }
        fn fewer(&self, _: usize, jobs: usize) {
            self.log.lock().unwrap().push(format!("fewer {jobs}"));
        }
    }
    fn finish(pool: &Pool<Arc<Fake>>) -> Status {
        pool.wait(Duration::from_secs(20))
    }

    #[test]
    fn costliest_first_and_never_more_than_asked() {
        let f = Arc::new(Fake { ms: 5, good: vec![0, 2], ..Fake::default() });
        let pool = Pool::new(Arc::clone(&f), 1, 0).unwrap();
        pool.add(Kind::Always, u64::MAX, 0, 1);
        for cost in [5, 9, 7, 8] {
            pool.add(Kind::Compile, cost, 0, 10);
        }
        pool.add(Kind::Reuse, 0, 0, 100);
        let s = finish(&pool);
        assert_eq!((s.left, s.reused, s.compiled, s.done_bytes), (0, 2, 4, 141));
        assert!(s.failure.is_none() && f.most.load(SeqCst) == 1);
        let log = f.log.lock().unwrap().clone();
        let at = |x: &str| log.iter().position(|l| l == x).unwrap();
        assert!(at("start 4") < at("start 1") && at("start 3") < at("start 1"), "{log:?}");
        assert!(log.contains(&"start 0".to_string()) && !log.contains(&"start 2".to_string()));
    }

    #[test]
    fn runs_side_by_side_within_the_memory() {
        for (budget, most) in [(0, 8), (30, 3), (5, 1)] {
            let f = Arc::new(Fake { ms: 20, ..Fake::default() });
            let pool = Pool::new(Arc::clone(&f), 8, budget).unwrap();
            for _ in 0..24 {
                pool.add(Kind::Compile, 1, 10, 0);
            }
            let s = finish(&pool);
            assert_eq!((s.left, s.compiled), (0, 24));
            let ran = f.most.load(SeqCst);
            assert!(ran <= most && (most == 1 || ran > 1), "{ran} at once under {budget}");
        }
    }

    #[test]
    fn out_of_memory_runs_again_with_fewer() {
        let f = Arc::new(Fake { ms: 10, hungry: AtomicUsize::new(3), ..Fake::default() });
        let pool = Pool::new(Arc::clone(&f), 8, 0).unwrap();
        for _ in 0..16 {
            pool.add(Kind::Compile, 1, 0, 0);
        }
        let s = finish(&pool);
        assert_eq!((s.failure, s.compiled), (None, 16));
        assert!(f.log.lock().unwrap().iter().any(|l| l.starts_with("fewer")));
        // alone and still out of memory: the file's own failure, not an endless loop
        let f = Arc::new(Fake { ms: 1, hungry: AtomicUsize::new(1000), ..Fake::default() });
        let pool = Pool::new(Arc::clone(&f), 4, 0).unwrap();
        pool.add(Kind::Compile, 1, 0, 0);
        assert_eq!(finish(&pool).failure, Some(Failure::Failed(0, 9)));
    }

    #[test]
    fn a_failure_ends_the_rest() {
        type Case = (Fake, Failure);
        let base = || Fake { ms: 10, ..Fake::default() };
        let cases: [Case; 3] = [
            (Fake { fails: vec![3], ..base() }, Failure::Failed(3, 7)),
            (Fake { no_source: Some(3), ..base() }, Failure::NoSource(3)),
            (Fake { bad_object: Some(3), ..base() }, Failure::NotKept(3, "empty".into())),
        ];
        for (fake, want) in cases {
            let f = Arc::new(fake);
            let pool = Pool::new(Arc::clone(&f), 4, 0).unwrap();
            for i in 0..200 {
                pool.add(Kind::Compile, 1000 - i, 0, 0);
            }
            let s = finish(&pool);
            assert_eq!(s.failure, Some(want));
            drop(pool);
            assert!(f.procs.lock().unwrap().is_empty(), "nothing is left running");
            assert!(f.next.load(SeqCst) < 100, "nothing more was started");
        }
    }

    #[test]
    fn dropping_it_stops_the_compilers() {
        let f = Arc::new(Fake { ms: 60_000, ..Fake::default() });
        let pool = Pool::new(Arc::clone(&f), 4, 0).unwrap();
        for _ in 0..8 {
            pool.add(Kind::Compile, 1, 0, 0);
        }
        while f.procs.lock().unwrap().len() < 4 {
            std::thread::yield_now();
        }
        let since = Instant::now();
        drop(pool);
        assert!(since.elapsed() < Duration::from_secs(2) && f.procs.lock().unwrap().is_empty());
    }
}
