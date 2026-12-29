use std::io::Write;

use super::*;

const LENGTH: usize = 300 * SECTOR as usize;

fn disk() -> (Disk, Vec<u8>) {
    let bytes: Vec<u8> = (0..LENGTH).map(|at| (at / 7) as u8).collect();
    let mut base = tempfile::tempfile().unwrap();
    base.write_all(&bytes).unwrap();
    (Disk::new(base).unwrap(), bytes)
}

fn write(disk: &Disk, model: &mut [u8], at: usize, length: usize, value: u8) {
    let bytes = vec![value; length];
    let sink = disk.sink(at as u64, length as u64).unwrap();
    sink.write_all_at(&bytes, at as u64).unwrap();
    disk.wrote(at as u64, length as u64);
    model[at..at + length].copy_from_slice(&bytes);
}

fn seen(disk: &Disk) -> Vec<u8> {
    let mut bytes = vec![0; LENGTH];
    disk.read_all(&mut bytes).unwrap();
    bytes
}

struct Random(u64);

impl Random {
    fn below(&mut self, most: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.0 >> 33) as usize % most
    }
}

fn scribble(disk: &Disk, model: &mut [u8], random: &mut Random) {
    for _ in 0..random.below(12) {
        let sector = random.below(299);
        let most = (300 - sector).min(140) * SECTOR as usize;
        // One in four ends inside a sector.
        let mut length = random.below(most) + 1;
        if random.below(4) != 0 {
            length = length.next_multiple_of(SECTOR as usize);
        }
        let value = random.below(256) as u8;
        write(disk, model, sector * SECTOR as usize, length, value);
        assert!(seen(disk) == model, "a write is not read back");
    }
}

#[test]
fn a_disk_goes_back_to_its_point_again_and_again_and_its_file_is_never_written() {
    let (mut disk, bytes) = disk();
    let mut random = Random(1);
    let mut model = bytes.clone();
    disk.keep_writes().unwrap();
    scribble(&disk, &mut model, &mut random);
    write(&disk, &mut model, 62 * 512, 5 * 512, 0xee);
    disk.keep_point().unwrap();
    for _ in 0..300 {
        let mut now = model.clone();
        scribble(&disk, &mut now, &mut random);
        let differ = seen(&disk) != model;
        let dropped = disk.rewind(0).unwrap();
        assert!(!differ || dropped > 0);
        assert!(seen(&disk) == model, "the disk is not the point's");
        assert_eq!(disk.rewind(0).unwrap(), 0);
    }
    let mut base = vec![0; LENGTH];
    disk.base().read_exact_at(&mut base, 0).unwrap();
    assert!(base == bytes, "the file was written");
}

#[test]
fn a_disk_that_keeps_no_writes_writes_its_file_and_goes_back_nowhere() {
    let (mut disk, mut model) = disk();
    write(&disk, &mut model, 512, 700, 9);
    let mut base = vec![0; LENGTH];
    disk.base().read_exact_at(&mut base, 0).unwrap();
    assert!(base == model);
    assert!(disk.keep_point().is_err());
    assert!(disk.rewind(0).is_err());
}

#[test]
fn a_disk_goes_to_any_of_its_points_and_every_point_stays_whole() {
    let (mut disk, bytes) = disk();
    let mut random = Random(2);
    let mut now = bytes.clone();
    disk.keep_writes().unwrap();
    let mut points = Vec::new();
    for round in 0..400 {
        scribble(&disk, &mut now, &mut random);
        // Points are also taken after a jump, over what was jumped to.
        if points.len() < 7 && (points.is_empty() || random.below(8) == 0) {
            disk.keep_point().unwrap();
            points.push(now.clone());
            scribble(&disk, &mut now, &mut random);
        }
        let to = random.below(points.len());
        disk.rewind(to).unwrap();
        now.clone_from(&points[to]);
        assert!(seen(&disk) == now, "round {round}: not the point {to}");
    }
    assert_eq!(points.len(), 7);
    assert!(disk.rewind(points.len()).is_err());
    let mut base = vec![0; LENGTH];
    disk.base().read_exact_at(&mut base, 0).unwrap();
    assert!(base == bytes, "the file was written");
}
