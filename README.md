# portable-pod

Plain-old-data types whose bytes are **identical on every machine**.

```rust
use portable_pod::{Pod, bytes_of};

#[derive(Clone, Copy, Pod)]
#[repr(C)]
struct Header {
    magic: u32,
    version: u32,
}

assert_eq!(bytes_of(&Header { magic: 1, version: 2 }).len(), 8);
```

## Should you use this, or `bytemuck`?

**If your bytes never leave the machine, use [`bytemuck`](https://docs.rs/bytemuck).** It is more capable, more widely used, and this crate is not trying to replace it.

Use this one if your bytes are written to a file, sent over a network, hashed into a checksum that another machine must reproduce, or compared against a run on a different target. There is one specific reason:

```rust,ignore
unsafe impl Pod for usize {}   // bytemuck does this. portable-pod does not.
```

A struct containing a `usize` is four bytes wide on a 32-bit target and eight on a 64-bit one. So:

- a checksum differs between a server and a client that are supposed to agree,
- a save file written on one target fails to load on another,
- a wire format silently changes size when the target does.

None of these are caught by a test suite that runs on one architecture. They surface as cross-platform divergence, which is the most expensive place for a bug to surface.

`portable-pod` adds one property on top of "can be viewed as bytes": **position-independence**. No pointers, no references, no `usize`/`isize`, no atomics, no interior mutability. A value's representation depends on the value and nothing else.

## The derive does the work

Don't hand-write `unsafe impl Pod`. The usual version of that is a human doing arithmetic in a comment:

```rust,ignore
// SAFETY: repr(C), Copy, no padding: pos(16) + vel(16) + flags(4) + _pad(4) = 40 ...
unsafe impl Pod for Body {}
```

The comment goes stale when someone adds a field. `#[derive(Pod)]` proves three of the four clauses mechanically, and the diagnostic points at the field at fault. For a type without generic parameters it is the only error, however many places use the type:

```text
error[E0277]: `usize` is not `Pod`, so its bytes are not portable across machines
 --> src/wire.rs:8:13
  |
8 |     offset: usize,
  |             ^^^^^ the trait `Pod` is not implemented for `usize`
  |
  = note: not position-independent: `usize`, `isize`, pointers, references, atomics,
          `Cell`/`RefCell` — use a fixed-width integer such as `u32` or `u64`
```

Padding is proved absent by one equation, `size_of::<Self>() == sum of field sizes`, which
under `repr(C)` rules out internal and tail padding alike:

```text
error[E0080]: evaluation panicked: `Padded` has padding, so it cannot be `Pod`:
`size_of::<Padded>()` exceeds the sum of its field sizes, and reading a padding byte observes
uninitialized memory. It is 8 bytes and its fields sum to 5. The first gap is 3 bytes, after
`a: u8` (1 byte at offset 0, ending at 1) and before `b: u32` (4 bytes, 4-aligned, at offset 4).
To close it, a field at offset 1 can be at most 1-aligned, and `[u8; 3]` fits exactly. Under
`repr(C)` each field goes at the next offset that is a multiple of its alignment, and the size is
rounded up to the struct's alignment. Reorder the fields widest-first, or insert explicit zeroed
padding fields. Always-zero padding is not an escape: a typed copy leaves padding uninitialized
however the value was built.
```

This works for generic types too, **per instantiation** — `Ring<3>` and `Ring<4>` are proved separately, and neither has to be named in a test:

```rust
use portable_pod::Pod;

#[derive(Clone, Copy, Pod)]
#[repr(C)]
struct Ring<const N: usize> {
    slots: [u32; N],
    len: u32,
}
```

A generic type does not have to declare `Copy` on its own parameters; the derive discharges the `Pod: Copy` obligation itself, so bounds can live on the impls where they usually belong.

## Re-exporting `Pod` from your own crate

A library that wants to give its users one vocabulary will re-export the trait. The trait re-exports like anything else — but the **derive** has to be told where it went, because its expansion names `::portable_pod::Pod`, which does not resolve in a crate that depends on *your* library rather than on this one. Without it, your users get ``cannot find `portable_pod` in the crate root``.

`#[pod(crate = ...)]` names the path:

```rust
use portable_pod::Pod;

// Stand-in for the re-exporting library. `pub use portable_pod::Pod;` is all it needs —
// the trait is the only item the expansion names.
mod my_engine {
    pub mod mem {
        pub use portable_pod::Pod;
    }
}

#[derive(Clone, Copy, Pod)]
#[repr(C)]
#[pod(crate = crate::my_engine::mem)]
struct Wire {
    id: u64,
    kind: u32,
    flags: u32,
}

fn main() {}
```

The value is a **path**, not a string. `serde` and `bytemuck` spell their equivalents with quotes; writing quotes here is an error that tells you to drop them.

## Pinning the layout

The derive proves there is no padding. It cannot tell whether the layout is the one your bytes were written against: add a field, widen one, or drop an `align(16)`, and the type is still padding-free while every checksum, save file and wire message built on it has changed meaning. Where that matters, pin it:

```rust
use portable_pod::Pod;

#[derive(Clone, Copy, Pod)]
#[repr(C)]
#[pod(size = 16, align = 8)]
struct Record {
    id: u64,
    kind: u32,
    flags: u32,
}
```

A pin that holds costs nothing at run time. One that doesn't is a compile error at the pinned value, and it names the real size:

```text
error[E0308]: mismatched types
 --> src/wire.rs:3:14
  |
3 | #[pod(size = 12)]
  |              ^^ expected an array with a size of 12, found one with a size of 16
```

The values are `usize` constant expressions. On a generic type they can use the type's parameters, `#[pod(size = 4 * N + 4)]`, and are checked per instantiation like the padding proof. Parenthesise a shift, `size = (1 << 4)`, since a bare `<` reads as generic arguments.

Alignment is the one property that can differ between targets: a `u64` is 4-aligned on 32-bit x86. If `align = 8` has to hold everywhere, say so with `#[repr(C, align(8))]`.

## Refusing bytes written against another layout

A size pin cannot see two `u32` fields swapped, or a `u32` retyped as an `i32`: the size is the same, and old bytes read back as the wrong values. Every `Pod` type has `SHAPE`, a 64-bit hash of its field names and types, for a file, replay or wire header to carry and a reader to compare:

```rust
use portable_pod::Pod;

#[derive(Clone, Copy, Pod)]
#[repr(C)]
struct V1 { lo: u32, hi: u32 }

#[derive(Clone, Copy, Pod)]
#[repr(C)]
struct V2 { hi: u32, lo: u32 }

assert_ne!(V1::SHAPE, V2::SHAPE);
```

The derive folds in each field's name and type in order, each const generic parameter's value, and the size; `#[pod(shape_with = <u64>)]` adds anything else, such as the variant table of an enum stored as an integer. A type's own name is left out so that renaming it does not invalidate stored data, which means `Tick(u64)` and `Money(u64)` share a shape. A hand-written impl reports `None` unless it computes one, and `None` spreads to anything containing it.

A newtype that is a compile-time distinction only, such as a typed ID whose bytes mean exactly what its field's do, can take its field's shape instead with `#[pod(transparent)]`, so that retyping a field from `u32` to `UserId(u32)` keeps old data readable. It is opt-in because it changes the newtype's shape from the struct shape it has without it:

```rust
use portable_pod::Pod;

#[derive(Clone, Copy, Pod)]
#[repr(transparent)]
#[pod(transparent)]
struct UserId(u32);

assert_eq!(UserId::SHAPE, u32::SHAPE);
```

The value is the same on every target and is a persistence format: the algorithm is documented exactly in the `shape` module and changes only in a semver-major release.

One thing to know when upgrading: if a trait of yours also has an associated item named `SHAPE`, `T::SHAPE` becomes ambiguous (error E0034) in generic code bounded by both traits, or on a type that implements both while both traits are in scope. Write `<T as MyTrait>::SHAPE`.

## Two things to know

**Big-endian targets are refused, not caveated.** `bytes_of` gives you the native representation, so on a big-endian target a `u32`'s bytes would disagree with every little-endian peer — the same across-machine disagreement this crate exists to prevent, and just as invisible to a test suite running on one target. So the crate does not compile there:

```text
error: portable-pod refuses to build for a big-endian target. `bytes_of` would yield
big-endian bytes that disagree with every little-endian peer, and no test running only on
this target could observe the disagreement. [...] enable the crate's `allow-big-endian` feature.
```

Every mainstream target is little-endian, and WebAssembly is little-endian by specification, so this costs nothing in practice; what it excludes is `s390x`, `powerpc64`, and the big-endian configurations of bi-endian architectures like `aarch64_be-unknown-linux-gnu`. Inside that boundary the promise is unconditional. If you want the layout guarantees alone and accept native-endian bytes, enable `allow-big-endian`.

**`cargo check` does not catch padded generic types, and the check has a scope.** A generic type's proof is an associated const evaluated per monomorphization, so the failure is a post-monomorphization error: concrete types are caught by `cargo check`, generic ones need `cargo build` or `cargo test`.

More important is *which* instantiations are checked: those that **reach this crate** — passed to `bytes_of`, `zeroed`, `read_pod`, or contained in a type that is. A `Ring<3>` your program only constructs and reads directly is checked by nothing. Name it with `assert_layout` to check it deliberately. It is a `const fn`, so a `const` item beside the type makes the check a build error that `cargo check` reports too, with no test to run:

```rust
use portable_pod::{assert_layout, Pod};

#[derive(Clone, Copy, Pod)]
#[repr(C)]
struct Ring<const N: usize> { slots: [u32; N], len: u32 }

const _: () = assert_layout::<Ring<3>>();
const _: () = assert_layout::<Ring<7>>();
```

## `bool` is not `Pod`

Only `0` and `1` are valid `bool`s, so materializing any other byte as one is undefined behavior — which makes `bool` unsound to reconstruct from bytes you did not write. Use `Bit`, a one-byte flag defined for all 256 patterns:

```rust
use portable_pod::Bit;

let flag = Bit::new(true);
assert!(flag.get());
```

A hostile input that injects `0x7f` produces a *different value*, never undefined behavior. That is the whole distinction.

## Floats are excluded deliberately

`f32` and `f64` are any-bit-pattern in the strict sense, but NaN payloads and signaling behavior are not stable across targets and toolchains, which defeats the property this crate exists to provide. Use a fixed-point type built on integers, or use `bytemuck`.

## Features

| Feature | Default | What it does |
| --- | --- | --- |
| `derive` | yes | `#[derive(Pod)]` |
| `alloc` | yes | `boxed_zeroed`, `boxed_zeroed_with` |

The crate is `no_std` unconditionally, and it has **zero dependencies with no footnote attached** — not "zero at runtime", not "zero unless you use the derive". A plain `cargo add portable-pod`, default features and all, builds this crate and its own derive and nothing else. The derive is written against `proc_macro`, which ships with the compiler like `core` and `alloc`, so there is no `syn`, no `quote`, no `proc-macro2`.

CI asserts this in all three configurations, so it cannot quietly regress: `cargo tree -e normal` is one line for `-p portable-pod --no-default-features`, one line for `-p portable-pod-derive`, and two for `-p portable-pod --all-features`.

## Versions

`portable-pod` and `portable-pod-derive` are released together and must be used together: each runtime release depends on exactly one derive version (`=`), because the derive's expansion names items of the runtime it ships with. Depend on `portable-pod` only and let it choose the derive; never add or update `portable-pod-derive` on its own.

The two carry different version numbers. The derive that emits `Pod::SHAPE` is 0.2.0, first paired with runtime 0.1.5, so that a project still on runtime 0.1.4, which accepts any `0.1.x` derive, cannot be moved onto it by `cargo update -p portable-pod-derive` or a bot and fail to compile. The current pair is `portable-pod` 0.1.8 with `portable-pod-derive` 0.2.2.

## License

MIT OR Apache-2.0, at your option.
