pub trait Clock {
    fn unix_millis(&self) -> u64;
}
