use portable_pod::Pod;
#[derive(Clone, Copy, Pod)]
#[repr(C)]
struct Record {
    id: u32,
    kind: u16,
    stamp: u64,
    flag: u8,
}
fn main() {}
