"""Koe's Vulkan shaders as the package ships them, read out of aizome-koe.

NVIDIA's cards run the ones with VK_NV_cooperative_matrix2. None of those may
multiply matrices in a loop the shader asks the driver to unroll: once such a
shader is busy, the driver compiles it again into one that takes gigabytes of
scratch memory on the card (whisper-rs-sys-nvidia-scratch.patch).
"""

import struct
import sys
from pathlib import Path

MAGIC = struct.pack("<I", 0x07230203)
OP_FUNCTION_END = 56
OP_LOOP_MERGE = 246
OP_LABEL = 248
OP_COOPERATIVE_MATRIX_MUL_ADD = 4459
# How that extension's shaders, and only they, load a matrix.
OP_COOPERATIVE_MATRIX_LOAD_TENSOR_NV = 5367
UNROLL = 1


def instructions(data: bytes, at: int):
    """The module's instructions from `at`, until what follows isn't one."""
    at += 20
    while at + 4 <= len(data) and data[at : at + 4] != MAGIC:
        word = struct.unpack_from("<I", data, at)[0]
        opcode, words = word & 0xFFFF, word >> 16
        if words == 0 or at + 4 * words > len(data):
            return
        yield opcode, struct.unpack_from(f"<{words - 1}I", data, at + 4)
        at += 4 * words


def multiplies(data: bytes, at: int) -> tuple[int, int]:
    """Its multiplies, and those in unrolled loops, if it's for NVIDIA's cards."""
    total = unrolled = 0
    nvidia = False
    merges: list[int] = []
    for opcode, operands in instructions(data, at):
        if opcode == OP_LOOP_MERGE and operands[2] & UNROLL:
            merges.append(operands[0])
        elif opcode == OP_LABEL and operands[0] in merges:
            del merges[merges.index(operands[0]) :]
        elif opcode == OP_FUNCTION_END:
            merges.clear()
        elif opcode == OP_COOPERATIVE_MATRIX_MUL_ADD:
            total += 1
            unrolled += bool(merges)
        elif opcode == OP_COOPERATIVE_MATRIX_LOAD_TENSOR_NV:
            nvidia = True
    return (total, unrolled) if nvidia else (0, 0)


def main(binary: Path) -> None:
    data = binary.read_bytes()
    modules = with_multiplies = unrolled = 0
    at = data.find(MAGIC)
    while at >= 0:
        total, bad = multiplies(data, at)
        modules += 1
        with_multiplies += total > 0
        unrolled += bad > 0
        at = data.find(MAGIC, at + 4)
    print(
        f"{modules} shaders, {with_multiplies} multiply matrices on NVIDIA's cards, {unrolled} of them in unrolled loops"
    )
    # None found at all would pass for the wrong reason.
    if with_multiplies == 0:
        sys.exit("error: no such shaders in this binary")
    if unrolled:
        sys.exit(
            f"error: {unrolled} shaders for NVIDIA's cards multiply matrices in unrolled loops (koe.md, Memory on NVIDIA cards)"
        )


if __name__ == "__main__":
    main(Path(sys.argv[1]))
