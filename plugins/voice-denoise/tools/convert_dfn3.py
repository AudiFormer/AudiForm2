# Converts DeepFilterNet3's three ONNX files (upstream's
# models/DeepFilterNet3_onnx.tar.gz, also in the deep-filter-rt crate) into
# model/dfn3.bin: every weight tensor, unchanged f32 values, by name.
#
#   python -I tools/convert_dfn3.py <folder with enc.onnx, erb_dec.onnx, df_dec.onnx> model/dfn3.bin
#
# Format (little-endian): b"DFN3W1\0\0", u32 count, then per tensor:
# u16 name length, name (UTF-8, "<model>:<onnx name>"), u8 dims, u32 per
# dim, then the f32 values.
import struct, sys
import numpy as np
import onnx
from onnx import numpy_helper

src, dst = sys.argv[1], sys.argv[2]
tensors = []
for model in ["enc", "erb_dec", "df_dec"]:
    g = onnx.load(f"{src}/{model}.onnx").graph
    for t in g.initializer:
        tensors.append((f"{model}:{t.name}", numpy_helper.to_array(t)))
    for n in g.node:
        if n.op_type != "Constant":
            continue
        for a in n.attribute:
            if a.name == "value":
                v = numpy_helper.to_array(a.t)
                if v.dtype == np.float32 and v.ndim >= 2:
                    tensors.append((f"{model}:{n.output[0]}", v))
with open(dst, "wb") as f:
    f.write(b"DFN3W1\0\0")
    f.write(struct.pack("<I", len(tensors)))
    total = 0
    for name, v in tensors:
        assert v.dtype == np.float32, name
        b = name.encode()
        f.write(struct.pack("<H", len(b)) + b + struct.pack("<B", v.ndim))
        f.write(struct.pack(f"<{v.ndim}I", *v.shape))
        f.write(np.ascontiguousarray(v, dtype="<f4").tobytes())
        total += v.size
print(len(tensors), "tensors,", total, "values")
