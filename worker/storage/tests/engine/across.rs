//! A volume that goes to another volume's point: one begun from the same
//! layers, on this worker or on another.

use super::*;
use virtax_storage::engine::ACROSS_MOST;

/// A volume as the record and the test know it.
struct Known {
    name: VolumeName,
    chain: Vec<String>,
    live: String,
    model: Model,
}

impl Known {
    fn new(name: &str, from: &Point) -> Self {
        Self {
            name: VolumeName::from(name),
            chain: from.chain.clone(),
            live: format!("{name}-0"),
            model: Model {
                bytes: from.bytes.clone(),
            },
        }
    }

    fn put(&self, place: &Place, on: &str) {
        let chain: Vec<&str> = self.chain.iter().map(String::as_str).collect();
        place.record.put(
            self.name.as_str(),
            self.model.bytes.len() as u64,
            &chain,
            Some(&self.live),
            Some(on),
        );
    }

    fn live(&self) -> LayerName {
        LayerName::from(self.live.as_str())
    }

    /// Takes a point: the live layer is frozen under a new one.
    fn point(&mut self, place: &Place, engine: &Engine, on: &str, next: String) -> Point {
        engine
            .freeze(&self.name, LayerName::from(next.as_str()))
            .expect("freeze");
        self.chain.push(std::mem::replace(&mut self.live, next));
        self.put(place, on);
        Point {
            chain: self.chain.clone(),
            bytes: self.model.bytes.clone(),
        }
    }
}

#[derive(Clone)]
struct Point {
    chain: Vec<String>,
    bytes: Vec<u8>,
}

impl Point {
    fn nothing(size: u64) -> Self {
        Self {
            chain: Vec::new(),
            bytes: vec![0; size as usize],
        }
    }

    /// As another volume is asked to go there.
    fn like(&self) -> RewindTo {
        RewindTo::Like(
            self.chain
                .iter()
                .map(|layer| LayerName::from(layer.as_str()))
                .collect(),
        )
    }
}

/// Two volumes, the second begun from a point of the first, each go to any
/// point of either as often as asked: they read each time as the point does,
/// whatever was written since, and take points of their own from there. So it
/// is with both on one worker and with each on its own, read ahead or not,
/// after the programs start again, with checkpoints of the logs in between;
/// and each point opened by itself is right to the end.
#[test]
fn a_volume_goes_to_any_point_of_another_and_every_point_stays_whole() {
    const POINTS: usize = 14;
    let place = Place::new(2048 * MIB, 4 * MIB, 2 * MIB);
    let _watch = watch(
        "a volume goes across",
        Duration::from_secs(900),
        &place,
        &[],
    );
    let size = 16 * MIB;
    let begin = Point::nothing(size);
    let mut first = Known::new("v", &begin);
    let mut points = vec![begin];
    first.put(&place, "worker-0");
    let engine = place.worker("worker-0");
    let disk = engine.warm(&first.name).expect("warm");
    for (seed, next) in [(3, "v-1"), (4, "v-2")] {
        scribble(&mut first.model, &disk, seed, 12);
        points.push(first.point(&place, &engine, "worker-0", next.to_owned()));
    }
    disk.flush().expect("a flush");
    settle(&engine);
    drop(disk);
    let _ = engine.stop();
    let second = Known::new("w", &points[1]);
    let mut both = [first, second];
    let mut nodes = [String::from("worker-0"), String::from("worker-1")];
    let open = |both: &[Known; 2], nodes: &[String; 2]| {
        let mut engines: Vec<Arc<Engine>> = Vec::new();
        for (index, node) in nodes.iter().enumerate() {
            both[index].put(&place, node);
            engines.push(match nodes[0] == *node && index == 1 {
                true => Arc::clone(&engines[0]),
                false => place.worker(node),
            });
        }
        let disks: Vec<Arc<Disk>> = both
            .iter()
            .zip(&engines)
            .map(|(known, engine)| engine.warm(&known.name).expect("warm"))
            .collect();
        (engines, disks)
    };
    let (mut engines, mut disks) = open(&both, &nodes);
    let (mut across, mut own, mut ahead, mut opened) = (0, 0, 0, 0);
    let mut seed = 11;
    for round in 0..180u64 {
        seed = next(seed);
        let dice = (seed >> 33) % 100;
        let which = (seed >> 41) as usize % 2;
        let (known, engine, disk) = (&mut both[which], &engines[which], &disks[which]);
        if round % 3 != 0 {
            scribble(&mut known.model, disk, seed, (dice % 30) as usize);
        }
        match dice {
            0..15 if points.len() < POINTS => {
                let next = format!("{}-{}", known.name, points.len() + 10);
                points.push(known.point(&place, engine, &nodes[which], next));
                // Another worker reads it from the pool.
                disk.flush().expect("a flush");
                settle(engine);
            }
            15..22 => {
                disk.flush().expect("a flush");
                settle(engine);
            }
            22..30 => {
                for (disk, engine) in disks.iter().zip(&engines) {
                    disk.flush().expect("a flush");
                    settle(engine);
                }
                drop(std::mem::take(&mut disks));
                for engine in std::mem::take(&mut engines) {
                    let _ = engine.stop();
                }
                nodes = match (seed >> 50) % 3 {
                    0 => ["worker-0", "worker-0"],
                    1 => ["worker-0", "worker-1"],
                    _ => ["worker-2", "worker-0"],
                }
                .map(String::from);
                (engines, disks) = open(&both, &nodes);
                opened += 1;
            }
            _ => {
                let point = &points[(seed >> 45) as usize % points.len()];
                let mine = point.chain.iter().all(|layer| known.chain.contains(layer));
                let to = match (mine && dice % 2 == 0, point.chain.last()) {
                    (true, Some(top)) => RewindTo::Layer(LayerName::from(top.as_str())),
                    (true, None) => RewindTo::Nothing,
                    (false, _) if point.chain.is_empty() => RewindTo::Nothing,
                    (false, _) => point.like(),
                };
                if dice % 3 != 0 {
                    engine.rewind_ahead(&known.name, &to).expect("read ahead");
                    ahead += 1;
                    // The machine runs on meanwhile.
                    known.model.check(disk);
                    scribble(&mut known.model, disk, seed + 1, 3);
                }
                engine
                    .rewind(&known.name, &known.live(), &to)
                    .expect("rewind");
                known.model.bytes.clone_from(&point.bytes);
                match mine {
                    true => own += 1,
                    false => across += 1,
                }
            }
        }
        for (known, disk) in both.iter().zip(&disks) {
            known.model.check(disk);
        }
    }
    println!(
        "{across} rewinds to another's point, {own} to one's own, {ahead} read ahead, {opened} opens"
    );
    assert_eq!(points.len(), POINTS);
    assert!(across > 30 && own > 30 && ahead > 40 && opened > 5);
    for (disk, engine) in disks.iter().zip(&engines) {
        disk.flush().expect("a flush");
        settle(engine);
    }
    let fresh = place.worker("worker-9");
    for (at, point) in points.iter().enumerate() {
        let copy = Known::new(&format!("copy-{at}"), point);
        copy.put(&place, "worker-9");
        let disk = fresh.warm(&copy.name).expect("warm a copy of a point");
        copy.model.check(&disk);
    }
}

/// The two volumes of the tests below: `v` at two points, `w` begun from the
/// first and at one of its own, each with writes after it.
fn two(place: &Place, size: u64) -> (Known, Known, Point) {
    let mut first = Known::new("v", &Point::nothing(size));
    first.put(place, "worker-0");
    let engine = place.worker("worker-0");
    let disk = engine.warm(&first.name).expect("warm");
    scribble(&mut first.model, &disk, 31, 8);
    let shared = first.point(place, &engine, "worker-0", String::from("v-1"));
    scribble(&mut first.model, &disk, 32, 8);
    let theirs = first.point(place, &engine, "worker-0", String::from("v-2"));
    scribble(&mut first.model, &disk, 33, 8);
    disk.flush().expect("a flush");
    settle(&engine);
    drop(disk);
    let _ = engine.stop();
    let second = Known::new("w", &shared);
    second.put(place, "worker-1");
    (first, second, theirs)
}

/// What was opened of another volume to copy from it is given up again on a
/// worker where no volume uses it, and a storage server that ended after it
/// read ahead goes there all the same.
#[test]
fn what_is_read_of_another_volume_is_not_kept_here() {
    let place = Place::small();
    let (_, mut second, theirs) = two(&place, 16 * MIB);
    let engine = place.worker("worker-1");
    let disk = engine.warm(&second.name).expect("warm");
    scribble(&mut second.model, &disk, 41, 8);
    engine
        .rewind_ahead(&second.name, &theirs.like())
        .expect("read ahead");
    assert!(
        engine.log_stats(&LayerName::from("v-1")).is_none(),
        "the other volume's layer is not open here any more"
    );
    assert!(
        engine.log_stats(&LayerName::from("v-0")).is_some(),
        "the one both have is"
    );
    disk.flush().expect("a flush");
    settle(&engine);
    drop(disk);
    let _ = engine.stop();
    let engine = place.worker("worker-1");
    let disk = engine.warm(&second.name).expect("warm again");
    second.model.check(&disk);
    engine
        .rewind(&second.name, &second.live(), &theirs.like())
        .expect("rewind");
    Model {
        bytes: theirs.bytes.clone(),
    }
    .check(&disk);
    assert!(engine.log_stats(&LayerName::from("v-1")).is_none());
}

/// A point further away than is copied while a machine is held still, and one
/// with a layer that is nowhere, are refused with nothing changed.
#[test]
fn a_point_too_far_away_or_not_whole_is_refused_with_the_volume_as_it_was() {
    let place = Place::new(1024 * MIB, 4 * MIB, 2 * MIB);
    let size = ACROSS_MOST + 32 * MIB;
    let (mut first, mut second, _) = two(&place, size);
    let engine = place.worker("worker-0");
    let disk = engine.warm(&first.name).expect("warm");
    for at in 0..ACROSS_MOST / MIB + 1 {
        first
            .model
            .write(&disk, at * MIB, &pattern(at + 1, MIB as usize));
    }
    let far = first.point(&place, &engine, "worker-0", String::from("v-3"));
    disk.flush().expect("a flush");
    settle(&engine);
    let other = place.worker("worker-1");
    let disk = other.warm(&second.name).expect("warm");
    scribble(&mut second.model, &disk, 51, 8);
    let mut nowhere = far.clone();
    nowhere.chain.push(String::from("v-9"));
    for (point, why) in [(&far, "are copied while"), (&nowhere, "v-9")] {
        let end = |engine: &Engine| engine.log_stats(&second.live()).map(|stats| stats.end);
        let before = end(&other);
        for refused in [
            other.rewind_ahead(&second.name, &point.like()),
            other.rewind(&second.name, &second.live(), &point.like()),
        ] {
            let refused = refused.expect_err("refused");
            assert!(refused.to_string().contains(why), "{refused}");
            assert!(matches!(refused, NotRewound::Untouched(_)), "{refused:?}");
        }
        assert_eq!(end(&other), before, "nothing is appended");
        second.model.check(&disk);
    }
}

/// Where `read` is as only one of `before` and `point` has it, or as neither:
/// from which sector, how many, and whose.
fn stretches(read: &[u8], before: &[u8], point: &[u8]) -> Vec<(usize, usize, &'static str)> {
    let mut found: Vec<(usize, usize, &str)> = Vec::new();
    for (sector, read) in read.chunks(512).enumerate() {
        let of = |bytes: &[u8]| &bytes[sector * 512..(sector + 1) * 512] == read;
        let whose = match (of(before), of(point)) {
            (true, true) => continue,
            (true, false) => "before",
            (false, true) => "point",
            (false, false) if read.iter().all(|byte| *byte == 0) => "zeros",
            (false, false) => "neither",
        };
        match found.last_mut() {
            Some((from, count, of)) if *from + *count == sector && *of == whose => *count += 1,
            _ => found.push((sector, 1, whose)),
        }
    }
    found
}

/// A host that loses its power at any moment of such a rewind, with part of
/// what was copied safe and part not, comes back with the disk as it was
/// before it or as the point has it, and never with some of each.
#[test]
fn a_power_loss_in_the_middle_leaves_the_disk_before_or_at_the_point() {
    let (mut before, mut at_the_point) = (0, 0);
    for round in 0..12u64 {
        let place = Place::small();
        let root = place.dir.path().join("worker-1");
        std::fs::create_dir_all(&root).expect("the worker's disk");
        virtax_storage::durable::watch(&root);
        let (_, mut second, theirs) = two(&place, 32 * MIB);
        let gated = Arc::new(WritesHeld::new(place.base()));
        gated.let_go();
        let engine = place.worker_on("worker-1", Arc::clone(&gated) as Arc<dyn PoolIo>);
        let disk = engine.warm(&second.name).expect("warm");
        scribble(&mut second.model, &disk, 61 + round, 12);
        disk.flush().expect("a flush");
        settle(&engine);
        engine
            .rewind_ahead(&second.name, &theirs.like())
            .expect("read ahead");
        let going = {
            let (engine, name) = (Arc::clone(&engine), second.name.clone());
            let (live, to) = (second.live(), theirs.like());
            thread::spawn(move || engine.rewind(&name, &live, &to))
        };
        let going = if round % 4 == 3 {
            going.join().expect("no panic").expect("a rewind");
            settle(&engine);
            None
        } else {
            thread::sleep(Duration::from_millis(3 * round));
            Some(going)
        };
        // Nothing of this worker reaches the pool any more either: what its
        // program still does until it is stopped, no power loss would let it.
        gated.fail();
        let loss = virtax_storage::durable::PowerLoss::cut(&root);
        let at_cut = engine.log_stats(&second.live());
        drop(disk);
        let _ = engine.stop();
        let went = going.map(|going| format!("{:?}", going.join().expect("no panic")));
        let at_end = engine.log_stats(&second.live());
        drop(engine);
        let lost = loss.come_back().expect("the worker's disk comes back");
        let engine = place.worker("worker-1");
        let disk = engine.warm(&second.name).expect("warm again");
        println!(
            "round {round}: went {went:?}, {lost} files lost\n at the cut {at_cut:?}\n at the end {at_end:?}\n again {:?}",
            engine.log_stats(&second.live())
        );
        let mut read = vec![0; 32 * MIB as usize];
        disk.read(0, &mut read).expect("a read");
        match (read == second.model.bytes, read == theirs.bytes) {
            (true, false) => before += 1,
            (false, true) => at_the_point += 1,
            _ => panic!(
                "round {round}: the disk is neither as before nor at the point: {:?}",
                stretches(&read, &second.model.bytes, &theirs.bytes)
            ),
        }
    }
    println!("{before} times as before, {at_the_point} at the point");
    assert!(at_the_point >= 3, "those the pool had are at the point");
}
