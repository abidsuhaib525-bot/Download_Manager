#!/usr/bin/env python3
"""Pack extension/ into a signed CRX3 for Chrome/Edge external-extension install.

The private key lives in packaging/extension-key.pem and must match the
manifest "key" (public SPKI DER) so the derived extension ID stays stable.
Usage: python packaging/pack_extension.py [--out <crx path>]
"""
import argparse
import base64
import hashlib
import json
import os
import struct
import sys
import zipfile


def varint(n):
    out = bytearray()
    while True:
        b = n & 0x7F
        n >>= 7
        if n:
            out.append(b | 0x80)
        else:
            out.append(b)
            return bytes(out)


def pb_field(num, data):
    return varint((num << 3) | 2) + varint(len(data)) + data


def main():
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default=os.path.join(root, "dist", "mydlm-chrome.crx"))
    args = ap.parse_args()

    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import padding

    ext_dir = os.path.join(root, "extension")
    key_path = os.path.join(root, "packaging", "extension-key.pem")
    manifest = json.load(open(os.path.join(ext_dir, "manifest.json"), encoding="utf-8"))
    key = serialization.load_pem_private_key(open(key_path, "rb").read(), password=None)
    pub_der = key.public_key().public_bytes(
        serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo
    )
    manifest_key = base64.b64decode(manifest["key"])
    if manifest_key != pub_der:
        sys.exit("extension/manifest.json key does not match packaging/extension-key.pem")

    buf = bytearray()
    import io
    zbuf = io.BytesIO()
    with zipfile.ZipFile(zbuf, "w", zipfile.ZIP_DEFLATED) as z:
        for dirpath, dirnames, filenames in os.walk(ext_dir):
            dirnames[:] = [d for d in dirnames if d not in ("tests", "__pycache__")]
            for fn in sorted(filenames):
                if fn == "README.md":
                    continue
                full = os.path.join(dirpath, fn)
                rel = os.path.relpath(full, ext_dir).replace("\\", "/")
                z.write(full, rel)
    zip_bytes = zbuf.getvalue()

    crx_id = hashlib.sha256(pub_der).digest()[:16]
    ext_id = "".join(chr(ord("a") + ((b >> 4) & 0xF)) + chr(ord("a") + (b & 0xF)) for b in crx_id)
    signed_header_data = pb_field(1, crx_id)
    payload = (
        b"CRX3 SignedData\x00"
        + struct.pack("<I", len(signed_header_data))
        + signed_header_data
        + zip_bytes
    )
    sig = key.sign(payload, padding.PKCS1v15(), hashes.SHA256())
    proof = pb_field(1, pub_der) + pb_field(2, sig)
    header = pb_field(2, proof) + pb_field(10000, signed_header_data)
    crx = b"Cr24" + struct.pack("<II", 3, len(header)) + header + zip_bytes

    os.makedirs(os.path.dirname(args.out), exist_ok=True)
    with open(args.out, "wb") as f:
        f.write(crx)
    print(f"crx: {args.out} ({len(crx)} bytes) id={ext_id} version={manifest.get('version')}")


if __name__ == "__main__":
    main()
