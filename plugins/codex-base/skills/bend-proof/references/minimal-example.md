# Verified predecessor example

This example was checked on x86_64 Linux with official
[Bend 2.0.41](https://github.com/bendlang/bend/releases/tag/v2.0.41) and
[Lean 4.34.0](https://github.com/leanprover/lean4/releases/tag/v4.34.0).
The experiment used `BEND_DIR` from the official Bend archive and selected the
independent kernel with `BENDTT`. Build that kernel from the same release's
`bendtt.lean` with `lean` and `leanc`, and record its provenance.

Tool acquisition is a separate authorized action. No Bend/Lean package is
installed by Codex Base. The experiment used these official assets:

| Asset | SHA-256 |
|---|---|
| `bend-2.0.41-linux-x64.tar.gz` | `dd76436bd4f9fca944ca3a9afe5c4bfeb1d0049ec82186f174da470ffb73e25b` |
| `lean-4.34.0-linux.tar.zst` | `caaa98356098c85dc0fcbbd28e1ec66f39eb6551829972b752ff20e1286b646b` |

## Project files

Copy each block verbatim into the named file in one target-project directory.
`PROOF.bend` imports the laws, which import the implementation; it has no
runtime entry point. Laws express both zero and successor behavior.

`main.bend`:

```bend
import Base

def pred(n: Nat) -> Nat:
  match n:
    case 0n:
      0n
    case 1n+p:
      p
```

`LAWS.bend`:

```bend
import Base
import ./main.bend as Impl

law pred_zero:
  {Impl.pred(0n) == 0n : Nat}

law pred_succ:
  for +n: Nat
  {Impl.pred(1n+n) == n : Nat}
```

`PROOF.bend`:

```bend
import Base
import ./LAWS.bend as Laws

def Laws.pred_zero(): {==}

def Laws.pred_succ(n): {==}
```

`TEST.bend`:

```bend
import Base
import ./main.bend as Impl

def main() -> Nat & Nat:
  (Impl.pred(0n), Impl.pred(3n))
```

## Commands and observed results

With the fixed tools available, run in that directory:

```sh
bend version
lean --version
bend PROOF.bend
bend PROOF.bend --verdict
bend TEST.bend
```

All five commands exited 0. Version output identified `bend 2.0.41` and Lean
4.34.0. The ordinary check printed `ALL PROOFS CHECK` followed by
`Use --verdict for mathematical validity.` The formal verdict printed
`ALL PROOFS CHECK` after the independent kernel checked the translated BendTT
properties. The test output was `(0n, 2n)`. Compare both printed values with the
expected results. The verdict took 229 ms after a separate 37.745 s kernel build.

## Incorrect implementation

In a separate copy, leave laws, proof, and test unchanged and replace only
`main.bend` with:

```bend
import Base

def pred(n: Nat) -> Nat:
  0n
```

`bend PROOF.bend --verdict` exited 1 in 186 ms with `SOME PROOFS FAIL`,
an equality diagnostic (`expected : 0n`, `observed : n`, context `n : Nat`),
and location `Laws.pred_succ`. The ordinary checker rejected the implementation
before the independent kernel ran. Use a disposable copy and leave the agreed
properties intact.

## Historical Bend 2.0.38 result

The same four files previously passed all five commands with [Bend 2.0.38](https://github.com/bendlang/bend/releases/tag/v2.0.38)
and Lean 4.34.0. The Bend archive SHA-256 was
`f19d088b079c9e1a8834ecd153b7d58c11a5f8f9ab1bdb78dbc96a6bf49aaa81`.
The first verdict took 36.834 seconds including the kernel build, and each other
command took less than one second. The runtime printed `(0n, 2n)`. The incorrect
implementation exited 1 in 0.173 seconds with the same `Laws.pred_succ` diagnostic.
