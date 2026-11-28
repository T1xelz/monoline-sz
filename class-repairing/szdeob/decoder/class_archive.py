"""Inspect protected class records from the live STALZONE JVM's archive format."""
import ctypes
from dataclasses import dataclass
from hashlib import md5
from pathlib import Path

# Rust build of the record cipher (native/archive_cipher); the Python code below
# is the reference and the fallback when it is not built.
NATIVE_CIPHER = (Path(__file__).resolve().parents[2] / "native" / "archive_cipher" / "target" / "release"
                 / "archive_cipher.dll")


_ARCHIVE_SALT = 0x3D40D00
_ARCHIVE_KEY = 0x333DE00
_ROUND_CONSTANTS = 0x333F428
_SUBSTITUTION_TABLE = 0x333F440
_INVERSE_SUBSTITUTION_TABLE = 0x333F540
_FIELD_LOGARITHMS = 0x333F640
_FIELD_EXPONENTS = 0x3D415F0
_STREAM_TABLE = 0x3B77E40

_INVERSE_SHIFT_ROWS = (0, 13, 10, 7, 4, 1, 14, 11, 8, 5, 2, 15, 12, 9, 6, 3)
_INVERSE_MIX_EXPONENTS = (253, 134, 238, 124)
_RECORD_MAGIC = b"\xe6\x29"


@dataclass(frozen=True)
class ClassRecord:
    """The JVM's decrypted stream and the bytes seen by its scalar readers."""

    stream: bytes
    scalar_bytes: bytes

    @property
    def constant_pool_count(self):
        """Return the class-file constant_pool_count from the custom header."""
        if len(self.scalar_bytes) < 8 or self.scalar_bytes[:2] != _RECORD_MAGIC:
            raise ValueError("record has no complete E629 class header")
        encoded_count = int.from_bytes(self.scalar_bytes[6:8], "big")
        count = encoded_count - 0x4111
        if not 1 <= count <= 0xFFFF:
            raise ValueError(f"invalid encoded constant-pool count {encoded_count:#x}")
        return count


def _xor(left, right):
    return bytes(a ^ b for a, b in zip(left, right, strict=True))


def _expand_key(key, substitution, round_constants):
    schedule = bytearray(key)
    for round_constant in round_constants[1:]:
        previous = schedule[-4:]
        first_word = bytearray(substitution[value] for value in previous[1:] + previous[:1])
        first_word[0] ^= round_constant
        schedule.extend(_xor(schedule[-16:-12], first_word))
        for _ in range(3):
            schedule.extend(_xor(schedule[-16:-12], schedule[-4:]))
    return [bytes(schedule[i:i + 16]) for i in range(0, len(schedule), 16)]


def _gf_multiply(left, right, logarithms, exponents):
    if not left or not right:
        return 0
    return exponents[(logarithms[left] + logarithms[right]) % 255]


def _gf_divide(left, right, logarithms, exponents):
    if not left:
        return 0
    return exponents[(logarithms[left] - logarithms[right]) % 255]


def _invert_matrix(matrix, logarithms, exponents):
    size = len(matrix)
    augmented = [list(row) + [int(i == j) for j in range(size)]
                 for i, row in enumerate(matrix)]
    for column in range(size):
        pivot = next((row for row in range(column, size) if augmented[row][column]), None)
        if pivot is None:
            raise ValueError("archive cipher mix matrix is singular")
        augmented[column], augmented[pivot] = augmented[pivot], augmented[column]
        scale = augmented[column][column]
        augmented[column] = [_gf_divide(value, scale, logarithms, exponents)
                             for value in augmented[column]]
        for row in range(size):
            if row == column:
                continue
            factor = augmented[row][column]
            augmented[row] = [value ^ _gf_multiply(factor, pivot_value, logarithms, exponents)
                              for value, pivot_value in zip(augmented[row], augmented[column], strict=True)]
    return [row[size:] for row in augmented]


def read_archive_cipher(process, base):
    """Read the record cipher tables of the analysed jvm.dll build."""
    return dict(
        salt=process.read(base + _ARCHIVE_SALT, 16),
        key=process.read(base + _ARCHIVE_KEY, 16),
        round_constants=process.read(base + _ROUND_CONSTANTS, 11),
        substitution=process.read(base + _SUBSTITUTION_TABLE, 256),
        inverse_substitution=process.read(base + _INVERSE_SUBSTITUTION_TABLE, 256),
        field_logarithms=process.read(base + _FIELD_LOGARITHMS, 256),
        field_exponents=process.read(base + _FIELD_EXPONENTS, 256),
        stream_table=process.read(base + _STREAM_TABLE, 16),
    )


def _load_native():
    """decrypt_record from the Rust DLL, or None when it is not built."""
    if not NATIVE_CIPHER.is_file():
        return None
    function = ctypes.CDLL(str(NATIVE_CIPHER)).decrypt_record
    function.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_char_p, ctypes.c_char_p, ctypes.c_size_t,
                         ctypes.c_char_p, ctypes.c_char_p, ctypes.c_char_p, ctypes.c_char_p,
                         ctypes.c_char_p, ctypes.c_char_p]
    function.restype = ctypes.c_int
    return function


class ClassArchiveDecoder:
    """Decode class records using tables read from the running STALZONE JVM."""

    def __init__(self, process):
        if not process.is64:
            raise ValueError("class archive decoding requires the Windows x64 STALZONE JVM")
        jvm = process.module("jvm")
        if jvm is None:
            raise LookupError("jvm.dll is not loaded in the target process")
        self._load(read_archive_cipher(process, jvm.base))

    @classmethod
    def from_tables(cls, tables):
        """Build a decoder from a saved table snapshot (see szdeob.tables)."""
        decoder = cls.__new__(cls)
        decoder._load(tables)
        return decoder

    def _load(self, tables):
        self._salt = tables["salt"]
        substitution = tables["substitution"]
        self._inverse = tables["inverse_substitution"]
        logarithms = tables["field_logarithms"]
        exponents = tables["field_exponents"]
        self._stream_table = tables["stream_table"]
        if (len(self._salt) != 16 or len(self._stream_table) != 16
                or not all(self._inverse[value] == index for index, value in enumerate(substitution))
                or not all(exponents[logarithms[value]] == value for value in range(1, 256))):
            raise ValueError("class archive tables do not match the supported STALZONE JVM")
        self._round_keys = _expand_key(tables["key"], substitution, tables["round_constants"])
        self._mix = [
            bytes([0] + [exponents[(logarithms[value] + exponent) % 255]
                         for value in range(1, 256)])
            for exponent in _INVERSE_MIX_EXPONENTS
        ]
        coefficients = [table[1] for table in self._mix]
        a, b, c, d = coefficients
        inverse_mix = ((a, b, c, d), (d, a, b, c), (c, d, a, b), (b, c, d, a))
        self._forward_mix = _invert_matrix(inverse_mix, logarithms, exponents)
        self._field_logarithms = logarithms
        self._field_exponents = exponents
        self._substitution = substitution
        self._native = _load_native()
        self._native_tables = (b"".join(self._round_keys), len(self._round_keys), self._inverse,
                               b"".join(self._mix), bytes(_INVERSE_SHIFT_ROWS), self._stream_table)
        if self._native:
            # Self-check: the Rust build must agree with this reference code.
            sample = bytes((i * 37 + 11) & 0xFF for i in range(64))
            iv = b"0123456789abcdef"
            if self._decrypt_native(sample, iv) != self._decrypt_python(sample, iv):
                raise RuntimeError(f"{NATIVE_CIPHER} disagrees with the Python cipher; rebuild it")

    @property
    def cipher(self):
        return "rust" if self._native else "python"

    def _decrypt_python(self, encrypted, iv):
        stream = bytearray()
        previous = iv
        for offset in range(0, len(encrypted), 16):
            block = encrypted[offset:offset + 16]
            stream.extend(_xor(self._decrypt_block(block), previous))
            previous = block
        # The class parser's scalar readers use the next two encoded bytes.
        decoded = bytes((((value << 5) | (value >> 3)) & 0xFF)
                        ^ stream[index + 2]
                        ^ self._stream_table[(index + 2 + stream[index + 1]) & 0x0F]
                        for index, value in enumerate(stream[:-2]))
        return bytes(stream), decoded

    def _decrypt_native(self, encrypted, iv):
        stream = ctypes.create_string_buffer(len(encrypted))
        decoded = ctypes.create_string_buffer(len(encrypted) - 2)
        if self._native(encrypted, len(encrypted), iv, *self._native_tables, stream, decoded):
            raise ValueError("native cipher rejected the record length")
        return stream.raw, decoded.raw

    def entry_name(self, class_name):
        """Return the ZIP entry name for a dotted or slash-separated Java name."""
        internal_name = class_name.replace(".", "/").encode("utf-8")
        return md5(internal_name + self._salt, usedforsecurity=False).hexdigest()

    def _decrypt_block(self, block):
        state = _xor(block, self._round_keys[-1])
        m0, m1, m2, m3 = self._mix
        for round_key in self._round_keys[-2:0:-1]:
            state = _xor(bytes(self._inverse[state[i]] for i in _INVERSE_SHIFT_ROWS),
                         round_key)
            mixed = bytearray()
            for offset in range(0, 16, 4):
                a, b, c, d = state[offset:offset + 4]
                mixed.extend((m0[a] ^ m1[b] ^ m2[c] ^ m3[d],
                              m3[a] ^ m0[b] ^ m1[c] ^ m2[d],
                              m2[a] ^ m3[b] ^ m0[c] ^ m1[d],
                              m1[a] ^ m2[b] ^ m3[c] ^ m0[d]))
            state = mixed
        return _xor(bytes(self._inverse[state[i]] for i in _INVERSE_SHIFT_ROWS),
                    self._round_keys[0])

    def _encrypt_block(self, block):
        state = bytearray(self._substitution[value ^ self._round_keys[0][index]]
                          for index, value in enumerate(block))
        shifted = bytearray(16)
        for index, destination in enumerate(_INVERSE_SHIFT_ROWS):
            shifted[destination] = state[index]
        state = shifted

        for round_key in self._round_keys[1:-1]:
            mixed = bytearray(16)
            for offset in range(0, 16, 4):
                column = state[offset:offset + 4]
                for row, coefficients in enumerate(self._forward_mix):
                    value = 0
                    for index in range(4):
                        value ^= _gf_multiply(coefficients[index], column[index], self._field_logarithms,
                                              self._field_exponents)
                    mixed[offset + row] = value
            state = bytearray(self._substitution[value ^ round_key[index]]
                              for index, value in enumerate(mixed))
            shifted = bytearray(16)
            for index, destination in enumerate(_INVERSE_SHIFT_ROWS):
                shifted[destination] = state[index]
            state = shifted

        return _xor(state, self._round_keys[-1])

    def encode_scalar_bytes(self, scalar_bytes):
        """Encode E629 scalar-reader bytes into a padded decrypted record stream."""
        scalar_bytes = bytes(scalar_bytes)
        if len(scalar_bytes) < 8 or scalar_bytes[:2] != _RECORD_MAGIC:
            raise ValueError("scalar bytes must contain a complete E629 class header")
        stream_length = ((len(scalar_bytes) + 2 + 15) // 16) * 16
        decoded = scalar_bytes.ljust(stream_length - 2, b"\0")
        stream = bytearray(stream_length)
        for index in range(stream_length - 3, -1, -1):
            value = decoded[index] ^ stream[index + 2] ^ self._stream_table[
                (index + 2 + stream[index + 1]) & 0x0F
            ]
            stream[index] = ((value >> 5) | (value << 3)) & 0xFF
        return bytes(stream)

    def encrypt_record(self, class_name, stream):
        """Encrypt a decrypted E629 stream as its name-keyed archive record."""
        stream = bytes(stream)
        if not stream or len(stream) % 16:
            raise ValueError("record stream length must be a positive multiple of 16")
        entry = self.entry_name(class_name)
        previous = entry[-16:].encode("ascii")
        encrypted = bytearray()
        for offset in range(0, len(stream), 16):
            block = _xor(stream[offset:offset + 16], previous)
            previous = self._encrypt_block(block)
            encrypted.extend(previous)
        return bytes(encrypted)

    def read_class_record(self, archive, class_name):
        """Read a protected class from an open ZipFile by its Java name."""
        return self.read_record(archive, self.entry_name(class_name))

    def read_record(self, archive, entry, *, class_name=None):
        """Decode a ZIP entry, optionally deriving its CBC IV from the class name."""
        if len(entry) != 32 or any(char not in "0123456789abcdef" for char in entry):
            raise ValueError(f"invalid protected entry name {entry!r}")
        encrypted = archive.read(entry)
        if not encrypted or len(encrypted) % 16:
            raise ValueError(f"invalid protected record size for {entry!r}")

        iv_name = entry if class_name is None else self.entry_name(class_name)
        iv = iv_name[-16:].encode("ascii")
        decrypt = self._decrypt_native if self._native else self._decrypt_python
        stream, decoded = decrypt(encrypted, iv)
        if not decoded.startswith(_RECORD_MAGIC):
            raise ValueError(f"unexpected custom class header for {entry!r}")
        return ClassRecord(stream, decoded)


def simple_constant_pool_utf8(record):
    """Read ASCII Utf8 entries from the minimal E629 constant-pool subset.

    This handles pools containing only custom Utf8 (0x8d), Class (0x99), and
    the final game marker (0x89). String lengths are delimited by the next
    non-printable byte; the two bytes before each string are retained as an
    opaque per-entry encoding and are not treated as a standard u2 length.
    """
    data = record.scalar_bytes
    count = record.constant_pool_count
    cursor = 8
    strings = []
    for index in range(1, count):
        if cursor >= len(data):
            raise ValueError("truncated custom constant pool")
        tag = data[cursor]
        if tag == 0x8D:
            if cursor + 3 > len(data):
                raise ValueError("truncated custom Utf8 header")
            start = cursor + 3
            end = start
            while end < len(data) and 0x20 <= data[end] <= 0x7E:
                end += 1
            if end == start:
                raise ValueError(f"non-ASCII or empty Utf8 entry at index {index}")
            strings.append(data[start:end].decode("ascii"))
            cursor = end
        elif tag == 0x99:
            cursor += 4
        elif tag == 0x89 and index == count - 1:
            break
        else:
            raise ValueError(f"unsupported custom constant tag {tag:#x} at index {index}")
    return tuple(strings)
