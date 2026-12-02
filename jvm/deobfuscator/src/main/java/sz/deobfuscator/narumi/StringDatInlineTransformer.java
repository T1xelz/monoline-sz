package sz.deobfuscator.narumi;

import java.util.List;

import org.objectweb.asm.tree.AbstractInsnNode;
import org.objectweb.asm.tree.ClassNode;
import org.objectweb.asm.tree.LdcInsnNode;
import org.objectweb.asm.tree.MethodNode;

import sz.deobfuscator.StringTable;
import sz.deobfuscator.StringTable.Decryptor;
import uwu.narumi.deobfuscator.api.asm.ClassWrapper;
import uwu.narumi.deobfuscator.api.transformer.Transformer;

/**
 * Put the strings of `strings.dat` back into the bytecode: every
 * `getstatic <decryptor>.<field>; <int>; aaload` becomes `ldc "<string>"`
 * ({@link StringTable}).
 *
 * The decryptor is looked for in the input classes, then in the libraries: a
 * variant jar holds `strings.dat` but its decryptor is in the base jar. No
 * decryptor, no `strings.dat` or two decryptors fail the run instead of
 * leaving the strings encrypted.
 */
public class StringDatInlineTransformer extends Transformer {
    @Override
    protected void transform() throws Exception {
        List<ClassNode> classes = context().classes().stream().map(ClassWrapper::classNode).toList();
        Decryptor decryptor = StringTable.find(classes, context().getLibraries().compiledClasses().values());

        byte[] encrypted = context().getFile("strings.dat");
        if (encrypted == null) {
            encrypted = context().getFile("/strings.dat");
        }
        if (encrypted == null) {
            throw new IllegalStateException("the jar has no strings.dat");
        }

        String[] strings = StringTable.decrypt(encrypted, decryptor.key());
        LOGGER.info("string table: {} ({} strings)", decryptor, strings.length);

        scopedClasses().parallelStream().forEach(wrapper -> inline(wrapper, decryptor, strings));
    }

    private void inline(ClassWrapper wrapper, Decryptor decryptor, String[] strings) {
        for (MethodNode method : wrapper.classNode().methods) {
            if (method.instructions == null || method.instructions.size() == 0) {
                continue;
            }

            for (AbstractInsnNode instruction : method.instructions.toArray()) {
                AbstractInsnNode push = StringTable.constantIndex(instruction, decryptor);
                if (push == null) {
                    continue;
                }

                int index = StringTable.intValue(push);
                if (index < 0 || index >= strings.length) {
                    continue;
                }

                // getstatic; push; aaload  ->  ldc "<string>"
                AbstractInsnNode load = StringTable.nextReal(push);
                method.instructions.insertBefore(instruction, new LdcInsnNode(strings[index]));
                method.instructions.remove(push);
                method.instructions.remove(load);
                method.instructions.remove(instruction);
                markChange();
            }
        }
    }
}
