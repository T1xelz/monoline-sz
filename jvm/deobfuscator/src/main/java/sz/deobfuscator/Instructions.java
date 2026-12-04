package sz.deobfuscator;

import java.util.Arrays;

import org.objectweb.asm.Opcodes;

/** Lengths of standard JVM instructions in raw code bytes (JVM spec, chapter 6). */
final class Instructions {
    /** Length of every fixed-size opcode; switches and `wide` are computed. */
    private static final int[] LENGTHS = new int[256];

    static {
        Arrays.fill(LENGTHS, 1);

        for (int opcode : new int[] {0x10, 0x12, 0x15, 0x16, 0x17, 0x18, 0x19, 0x36, 0x37, 0x38, 0x39, 0x3a, 0xa9, 0xbc}) {
            LENGTHS[opcode] = 2;
        }
        for (int opcode : new int[] {0x11, 0x13, 0x14, 0x84, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xbb, 0xbd, 0xc0,
            0xc1, 0xc6, 0xc7}) {
            LENGTHS[opcode] = 3;
        }
        for (int opcode = 0x99; opcode <= 0xa8; opcode++) {
            LENGTHS[opcode] = 3; // if*, goto, jsr
        }
        LENGTHS[0xc5] = 4; // multianewarray
        for (int opcode : new int[] {0xb9, 0xba, 0xc8, 0xc9}) {
            LENGTHS[opcode] = 5; // invokeinterface, invokedynamic, goto_w, jsr_w
        }
    }

    private Instructions() {
    }

    /** Length of the instruction at `pc` of the code that starts at `start` in `data`. */
    static int length(byte[] data, int start, int pc) {
        int opcode = data[start + pc] & 0xff;

        return switch (opcode) {
            case Opcodes.TABLESWITCH -> {
                int padded = (pc + 4) & ~3;
                int low = readInt(data, start + padded + 4);
                int high = readInt(data, start + padded + 8);
                yield padded - pc + 12 + 4 * (high - low + 1);
            }
            case Opcodes.LOOKUPSWITCH -> {
                int padded = (pc + 4) & ~3;
                yield padded - pc + 8 + 8 * readInt(data, start + padded + 4);
            }
            case 0xc4 -> (data[start + pc + 1] & 0xff) == Opcodes.IINC ? 6 : 4; // wide
            default -> LENGTHS[opcode];
        };
    }

    private static int readInt(byte[] data, int at) {
        return (data[at] & 0xff) << 24 | (data[at + 1] & 0xff) << 16 | (data[at + 2] & 0xff) << 8 | (data[at + 3] & 0xff);
    }
}
