"""Zeichnet das App-Symbol (bernsteinfarbene Kiste mit Mittelnaht) und schreibt es als macOS-Symboldatei (.icns).

Aufruf: make_icon.py <ziel.icns>. Nur Standardbibliothek, damit der Bau ohne Zusatzpakete läuft.
"""
import struct
import sys
import zlib
from pathlib import Path

AMBER = (0xE8, 0xA3, 0x17)
SEAM = (0xF8, 0xF8, 0xF8)
# Apple lässt um das Symbol einen Rand frei. Die Kiste füllt rund 80 Prozent der Fläche.
BOX_SHARE = 0.80
CORNER_SHARE = 0.18
SEAM_SHARE = 0.045
# Glättet die Kanten: jeder Bildpunkt wird in 3 x 3 Teilpunkten abgetastet.
SAMPLES = 3
# Kennungen des icns-Formats für PNG-Bilder und ihre Kantenlänge in Bildpunkten.
# iconutil würde dasselbe bauen, verweigert aber in abgeschotteten Umgebungen den Dienst.
ICNS_ENTRIES = [
    (b"icp4", 16), (b"icp5", 32), (b"ic07", 128), (b"ic08", 256), (b"ic09", 512),
    (b"ic11", 32), (b"ic12", 64), (b"ic13", 256), (b"ic14", 512), (b"ic10", 1024),
]
ICNS_HEADER_SIZE = 8


def inside_box(x: float, y: float) -> bool:
    """Wahr, wenn der Punkt (0 bis 1) im abgerundeten Quadrat liegt."""
    half = BOX_SHARE / 2
    radius = CORNER_SHARE * BOX_SHARE
    dx = max(abs(x - 0.5) - (half - radius), 0.0)
    dy = max(abs(y - 0.5) - (half - radius), 0.0)
    return dx * dx + dy * dy <= radius * radius


def pixel(x: int, y: int, size: int) -> bytes:
    """Farbe und Deckkraft eines Bildpunkts als RGBA."""
    covered = 0
    seam = 0
    for sub_y in range(SAMPLES):
        for sub_x in range(SAMPLES):
            px = (x + (sub_x + 0.5) / SAMPLES) / size
            py = (y + (sub_y + 0.5) / SAMPLES) / size
            if inside_box(px, py):
                covered += 1
                if abs(px - 0.5) <= SEAM_SHARE / 2:
                    seam += 1
    if covered == 0:
        return b"\x00\x00\x00\x00"
    red, green, blue = (round((AMBER[i] * (covered - seam) + SEAM[i] * seam) / covered) for i in range(3))
    return bytes((red, green, blue, round(255 * covered / (SAMPLES * SAMPLES))))


def chunk(kind: bytes, data: bytes) -> bytes:
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


def png(size: int) -> bytes:
    """Fertige PNG-Datei eines quadratischen Symbols."""
    rows = b"".join(b"\x00" + b"".join(pixel(x, y, size) for x in range(size)) for y in range(size))
    header = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b"")


def main() -> None:
    """Schreibt die Symboldatei an den Pfad aus dem ersten Argument."""
    target = Path(sys.argv[1])
    target.parent.mkdir(parents=True, exist_ok=True)
    rendered: dict[int, bytes] = {}
    body = b""
    for kind, size in ICNS_ENTRIES:
        if size not in rendered:
            rendered[size] = png(size)
        body += kind + struct.pack(">I", ICNS_HEADER_SIZE + len(rendered[size])) + rendered[size]
    target.write_bytes(b"icns" + struct.pack(">I", ICNS_HEADER_SIZE + len(body)) + body)


if __name__ == "__main__":
    main()
