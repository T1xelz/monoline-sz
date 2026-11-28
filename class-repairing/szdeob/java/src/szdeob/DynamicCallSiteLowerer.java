package szdeob;

import java.io.IOException;
import java.lang.reflect.Field;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;

import org.objectweb.asm.ClassReader;
import org.objectweb.asm.ClassWriter;
import org.objectweb.asm.Handle;
import org.objectweb.asm.Opcodes;
import org.objectweb.asm.Type;
import org.objectweb.asm.commons.JSRInlinerAdapter;
import org.objectweb.asm.tree.FieldInsnNode;
import org.objectweb.asm.tree.FieldNode;
import org.objectweb.asm.tree.FrameNode;
import org.objectweb.asm.tree.IntInsnNode;
import org.objectweb.asm.tree.analysis.Analyzer;
import org.objectweb.asm.tree.analysis.AnalyzerException;
import org.objectweb.asm.tree.analysis.Frame;
import org.objectweb.asm.tree.analysis.SourceInterpreter;
import org.objectweb.asm.tree.analysis.SourceValue;
import org.objectweb.asm.tree.AbstractInsnNode;
import org.objectweb.asm.tree.ClassNode;
import org.objectweb.asm.tree.InsnList;
import org.objectweb.asm.tree.InsnNode;
import org.objectweb.asm.tree.IincInsnNode;
import org.objectweb.asm.tree.InvokeDynamicInsnNode;
import org.objectweb.asm.tree.JumpInsnNode;
import org.objectweb.asm.tree.LdcInsnNode;
import org.objectweb.asm.tree.LabelNode;
import org.objectweb.asm.tree.MethodInsnNode;
import org.objectweb.asm.tree.MethodNode;
import org.objectweb.asm.tree.MultiANewArrayInsnNode;
import org.objectweb.asm.tree.TypeInsnNode;
import org.objectweb.asm.tree.TryCatchBlockNode;
import org.objectweb.asm.tree.VarInsnNode;

/** Lowers supported JDK 9 dynamic call sites to ordinary class-file bytecode. */
public final class DynamicCallSiteLowerer {
    private static final String CONCAT_FACTORY = "java/lang/invoke/StringConcatFactory";
    private static final String LAMBDA_METAFACTORY = "java/lang/invoke/LambdaMetafactory";
    private static final String STRING_BUILDER = "java/lang/StringBuilder";
    private static final String STRING = "java/lang/String";
    private static final String LOOKUP = "java/lang/invoke/MethodHandles$Lookup";
    private static final String METHOD_HANDLE = "java/lang/invoke/MethodHandle";
    private static final String METHOD_HANDLES = "java/lang/invoke/MethodHandles";
    private static final String METHOD_TYPE = "java/lang/invoke/MethodType";
    private static final String CALL_SITE = "java/lang/invoke/CallSite";
    private static final String LIST = "java/util/List";
    private static final String ARRAYS = "java/util/Arrays";
    private static final String OBJECT = "java/lang/Object";
    private static final int JSR_W = 0xC9;

    private DynamicCallSiteLowerer() {
    }

    public static void main(String[] args) throws IOException {
        if (args.length < 2) {
            throw new IllegalArgumentException(
                    "usage: DynamicCallSiteLowerer input.class output-directory [--set-constant method descriptor instruction-index kind value ...]");
        }
        byte[] input = Files.readAllBytes(Path.of(args[0]));
        List<ConstantEdit> constantEdits = new ArrayList<>();
        List<InstructionEdit> instructionEdits = new ArrayList<>();
        parseEdits(args, constantEdits, instructionEdits);
        TransformResult result = lower(input, constantEdits, instructionEdits);
        Path outputDirectory = Path.of(args[1]);
        for (MapEntry entry : result.classes()) {
            Path output = outputDirectory.resolve(entry.internalName() + ".class");
            Files.createDirectories(output.getParent());
            Files.write(output, entry.bytes());
        }
    }

    public record MapEntry(String internalName, byte[] bytes) {
    }

    public record TransformResult(List<MapEntry> classes) {
    }

    public static TransformResult lower(byte[] input) {
        return lower(input, List.of(), List.of());
    }

    private static TransformResult lower(byte[] input, List<ConstantEdit> constantEdits,
                                         List<InstructionEdit> instructionEdits) {
        ClassReader reader = new ClassReader(input);
        ClassNode classNode = new ClassNode();
        reader.accept(classNode, 0);

        boolean changed = applyConstantEdits(classNode, constantEdits);
        changed |= applyInstructionEdits(classNode, instructionEdits);
        changed |= inlineLegacySubroutines(classNode);
        changed |= lowerMethodHandleInvocations(classNode);
        List<ClassNode> auxiliaryClasses = new ArrayList<>();
        int lambdaIndex = 0;
        for (MethodNode method : new ArrayList<>(classNode.methods)) {
            int nextLocal = method.maxLocals;
            for (AbstractInsnNode instruction = method.instructions.getFirst(); instruction != null;) {
                AbstractInsnNode next = instruction.getNext();
                if (instruction instanceof InvokeDynamicInsnNode dynamic
                        && isSupportedCallSite(dynamic)) {
                    String helperName = null;
                    LambdaMetadata lambdaMetadata = null;
                    if (dynamic.bsm.getOwner().equals(LAMBDA_METAFACTORY)) {
                        helperName = classNode.name + "$$E629Lambda$" + lambdaIndex++;
                        lambdaMetadata = parseLambdaMetadata(dynamic);
                        auxiliaryClasses.add(makeLambdaClass(classNode, helperName, dynamic,
                                lambdaMetadata));
                    }
                    method.instructions.insertBefore(instruction,
                            lowerCallSite(dynamic, nextLocal, helperName));
                    nextLocal = localEnd(dynamic, method, nextLocal);
                    method.instructions.remove(instruction);
                    changed = true;
                } else if (instruction instanceof InvokeDynamicInsnNode dynamic
                        && isSupportedStaticBootstrap(dynamic)) {
                    String suffix = Integer.toString(lambdaIndex++);
                    String fieldName = uniqueFieldName(classNode, "$e629$callSite$" + suffix);
                    String dispatchName = uniqueMethodName(classNode, "$e629$indy$" + suffix,
                            dynamic.desc);
                    String bootstrapName = uniqueMethodName(classNode, "$e629$bootstrap$" + suffix,
                            "()V");
                    String invokeName = uniqueMethodName(classNode, "$e629$invoke$" + suffix,
                            "(L" + METHOD_HANDLE + ";[Ljava/lang/Object;)Ljava/lang/Object;");
                    classNode.fields.add(new FieldNode(Opcodes.ACC_PRIVATE | Opcodes.ACC_STATIC
                            | Opcodes.ACC_SYNTHETIC, fieldName,
                            "L" + CALL_SITE + ";", null, null));
                    classNode.methods.add(makeReflectiveInvokeHelper(invokeName));
                    classNode.methods.add(makeBootstrapMethod(classNode, dynamic,
                            bootstrapName, fieldName, invokeName));
                    classNode.methods.add(makeDynamicDispatchMethod(classNode, dynamic,
                            dispatchName, bootstrapName, fieldName, invokeName));
                    method.instructions.set(instruction, new MethodInsnNode(Opcodes.INVOKESTATIC,
                            classNode.name, dispatchName, dynamic.desc, false));
                    changed = true;
                } else if (instruction instanceof LdcInsnNode constant
                        && (constant.cst instanceof Handle
                        || constant.cst instanceof Type type && type.getSort() == Type.METHOD)) {
                    method.instructions.insertBefore(instruction,
                            lowerMethodConstant(constant.cst, classNode.name));
                    method.instructions.remove(instruction);
                    changed = true;
                }
                instruction = next;
            }
        }

        if (!changed) {
            return new TransformResult(List.of(new MapEntry(classNode.name, input)));
        }

        ClassWriter writer = new ClassWriter(ClassWriter.COMPUTE_MAXS);
        classNode.accept(writer);
        List<MapEntry> classes = new ArrayList<>();
        for (ClassNode auxiliaryClass : auxiliaryClasses) {
            ClassWriter auxiliaryWriter = new ClassWriter(ClassWriter.COMPUTE_MAXS);
            auxiliaryClass.accept(auxiliaryWriter);
            classes.add(new MapEntry(auxiliaryClass.name, auxiliaryWriter.toByteArray()));
        }
        classes.add(new MapEntry(classNode.name, writer.toByteArray()));
        return new TransformResult(classes);
    }

    private record ConstantEdit(String methodName, String descriptor,
                                int instructionIndex, String kind, String value) {
    }

    private record InstructionEdit(String methodName, String descriptor,
                                   int instructionIndex, String operation,
                                   String opcodeName, List<String> operands) {
    }

    private static void parseEdits(String[] args, List<ConstantEdit> constantEdits,
                                   List<InstructionEdit> instructionEdits) {
        for (int index = 2; index < args.length;) {
            if (args[index].equals("--set-constant")) {
                if (index + 5 >= args.length) {
                    throw new IllegalArgumentException("truncated constant-edit arguments");
                }
                constantEdits.add(new ConstantEdit(args[index + 1], args[index + 2],
                        Integer.parseInt(args[index + 3]), args[index + 4], args[index + 5]));
                index += 6;
                continue;
            }
            if (!args[index].equals("--edit-instruction") || index + 5 >= args.length) {
                throw new IllegalArgumentException("invalid instruction-edit arguments");
            }
            int next = index + 6;
            List<String> operands = new ArrayList<>();
            while (next < args.length && !args[next].startsWith("--")) {
                operands.add(args[next++]);
            }
            instructionEdits.add(new InstructionEdit(args[index + 1], args[index + 2],
                    Integer.parseInt(args[index + 3]), args[index + 4], args[index + 5],
                    List.copyOf(operands)));
            index = next;
        }
    }

    private static boolean applyConstantEdits(ClassNode ownerClass, List<ConstantEdit> edits) {
        boolean changed = false;
        for (ConstantEdit edit : edits) {
            MethodNode targetMethod = null;
            for (MethodNode method : ownerClass.methods) {
                if (method.name.equals(edit.methodName())
                        && method.desc.equals(edit.descriptor())) {
                    targetMethod = method;
                    break;
                }
            }
            if (targetMethod == null) {
                throw new IllegalArgumentException("constant-edit target method not found: "
                        + edit.methodName() + edit.descriptor());
            }

            int instructionIndex = 0;
            AbstractInsnNode target = null;
            for (AbstractInsnNode instruction = targetMethod.instructions.getFirst();
                    instruction != null; instruction = instruction.getNext()) {
                if (instruction.getOpcode() < 0) {
                    continue;
                }
                if (instructionIndex++ == edit.instructionIndex()) {
                    target = instruction;
                    break;
                }
            }
            if (target == null) {
                throw new IllegalArgumentException("constant-edit instruction index out of range: "
                        + edit.instructionIndex());
            }
            targetMethod.instructions.set(target, constantPush(edit.kind(), edit.value(), target));
            changed = true;
        }
        return changed;
    }

    private static AbstractInsnNode constantPush(String kind, String text,
                                                  AbstractInsnNode target) {
        int opcode = target.getOpcode();
        if (kind.equals("int")) {
            if (!(opcode >= Opcodes.ICONST_M1 && opcode <= Opcodes.ICONST_5)
                    && !(target instanceof IntInsnNode
                    && (opcode == Opcodes.BIPUSH || opcode == Opcodes.SIPUSH))
                    && !(target instanceof LdcInsnNode ldc && ldc.cst instanceof Integer)) {
                throw new IllegalArgumentException("constant-edit target is not an int push");
            }
            return integerPush(Integer.parseInt(text));
        }
        if (kind.equals("long")) {
            if (!(opcode == Opcodes.LCONST_0 || opcode == Opcodes.LCONST_1)
                    && !(target instanceof LdcInsnNode ldc && ldc.cst instanceof Long)) {
                throw new IllegalArgumentException("constant-edit target is not a long push");
            }
            long value = Long.parseLong(text);
            if (value == 0L || value == 1L) {
                return new InsnNode(value == 0L ? Opcodes.LCONST_0 : Opcodes.LCONST_1);
            }
            return new LdcInsnNode(value);
        }
        if (kind.equals("float")) {
            if (!(opcode >= Opcodes.FCONST_0 && opcode <= Opcodes.FCONST_2)
                    && !(target instanceof LdcInsnNode ldc && ldc.cst instanceof Float)) {
                throw new IllegalArgumentException("constant-edit target is not a float push");
            }
            float value = Float.parseFloat(text);
            if (value == 0.0f || value == 1.0f || value == 2.0f) {
                return new InsnNode(Opcodes.FCONST_0 + (int) value);
            }
            return new LdcInsnNode(value);
        }
        if (kind.equals("double")) {
            if (!(opcode == Opcodes.DCONST_0 || opcode == Opcodes.DCONST_1)
                    && !(target instanceof LdcInsnNode ldc && ldc.cst instanceof Double)) {
                throw new IllegalArgumentException("constant-edit target is not a double push");
            }
            double value = Double.parseDouble(text);
            if (value == 0.0d || value == 1.0d) {
                return new InsnNode(Opcodes.DCONST_0 + (int) value);
            }
            return new LdcInsnNode(value);
        }
        if (kind.equals("string")) {
            if (!(target instanceof LdcInsnNode ldc && ldc.cst instanceof String)) {
                throw new IllegalArgumentException("constant-edit target is not a string LDC");
            }
            return new LdcInsnNode(text);
        }
        throw new IllegalArgumentException("unsupported constant-edit kind: " + kind);
    }

    private static AbstractInsnNode integerPush(int value) {
        if (value >= -1 && value <= 5) {
            return new InsnNode(value == -1 ? Opcodes.ICONST_M1 : Opcodes.ICONST_0 + value);
        }
        if (value >= Byte.MIN_VALUE && value <= Byte.MAX_VALUE) {
            return new IntInsnNode(Opcodes.BIPUSH, value);
        }
        if (value >= Short.MIN_VALUE && value <= Short.MAX_VALUE) {
            return new IntInsnNode(Opcodes.SIPUSH, value);
        }
        return new LdcInsnNode(value);
    }

    private static boolean applyInstructionEdits(ClassNode ownerClass,
                                                 List<InstructionEdit> edits) {
        boolean changed = false;
        for (InstructionEdit edit : edits) {
            MethodNode targetMethod = findMethod(ownerClass, edit.methodName(), edit.descriptor());
            AbstractInsnNode target = instructionAt(targetMethod, edit.instructionIndex());
            targetMethod.instructions.set(target, replacementInstruction(edit, targetMethod));
            changed = true;
        }
        return changed;
    }

    private static MethodNode findMethod(ClassNode ownerClass, String methodName,
                                         String descriptor) {
        for (MethodNode method : ownerClass.methods) {
            if (method.name.equals(methodName) && method.desc.equals(descriptor)) {
                return method;
            }
        }
        throw new IllegalArgumentException("instruction-edit target method not found: "
                + methodName + descriptor);
    }

    private static AbstractInsnNode instructionAt(MethodNode method, int targetIndex) {
        int index = 0;
        for (AbstractInsnNode instruction = method.instructions.getFirst(); instruction != null;
                instruction = instruction.getNext()) {
            if (instruction.getOpcode() < 0) {
                continue;
            }
            if (index++ == targetIndex) {
                return instruction;
            }
        }
        throw new IllegalArgumentException("instruction-edit index out of range: " + targetIndex);
    }

    private static AbstractInsnNode replacementInstruction(InstructionEdit edit,
                                                           MethodNode targetMethod) {
        int opcode = edit.operation().equals("ldc")
                ? Opcodes.LDC : opcodeValue(edit.opcodeName());
        List<String> operands = edit.operands();
        return switch (edit.operation()) {
            case "opcode" -> {
                requireOperands(edit, 0);
                if (!isOperandlessOpcode(opcode)) {
                    throw new IllegalArgumentException("opcode edit requires an operandless JVM opcode");
                }
                yield new InsnNode(opcode);
            }
            case "var" -> {
                requireOperands(edit, 1);
                if (!(opcode >= 0x15 && opcode <= 0x19 || opcode >= 0x36 && opcode <= 0x3a)) {
                    throw new IllegalArgumentException("var edit requires a load or store opcode");
                }
                yield new VarInsnNode(opcode, Integer.parseInt(operands.get(0)));
            }
            case "intinsn" -> {
                requireOperands(edit, 1);
                if (!(opcode == Opcodes.BIPUSH || opcode == Opcodes.SIPUSH
                        || opcode == Opcodes.NEWARRAY)) {
                    throw new IllegalArgumentException("intinsn edit requires BIPUSH, SIPUSH, or NEWARRAY");
                }
                yield new IntInsnNode(opcode, Integer.parseInt(operands.get(0)));
            }
            case "iinc" -> {
                requireOperands(edit, 2);
                if (opcode != Opcodes.IINC) {
                    throw new IllegalArgumentException("iinc edit requires the IINC opcode");
                }
                yield new IincInsnNode(Integer.parseInt(operands.get(0)),
                        Integer.parseInt(operands.get(1)));
            }
            case "type" -> {
                requireOperands(edit, 1);
                if (!(opcode == Opcodes.NEW || opcode == Opcodes.ANEWARRAY
                        || opcode == Opcodes.CHECKCAST || opcode == Opcodes.INSTANCEOF)) {
                    throw new IllegalArgumentException("type edit requires NEW, ANEWARRAY, CHECKCAST, or INSTANCEOF");
                }
                yield new TypeInsnNode(opcode, operands.get(0));
            }
            case "field" -> {
                requireOperands(edit, 3);
                if (!(opcode >= Opcodes.GETSTATIC && opcode <= Opcodes.PUTFIELD)) {
                    throw new IllegalArgumentException("field edit requires a field-access opcode");
                }
                yield new FieldInsnNode(opcode, operands.get(0), operands.get(1), operands.get(2));
            }
            case "method" -> {
                requireOperands(edit, 4);
                if (!(opcode >= Opcodes.INVOKEVIRTUAL && opcode <= Opcodes.INVOKEINTERFACE)) {
                    throw new IllegalArgumentException("method edit requires an invoke opcode");
                }
                yield new MethodInsnNode(opcode, operands.get(0), operands.get(1),
                        operands.get(2), Boolean.parseBoolean(operands.get(3)));
            }
            case "ldc" -> {
                requireOperands(edit, 1);
                yield new LdcInsnNode(ldcConstant(edit.opcodeName(), operands.get(0)));
            }
            case "multiarray" -> {
                requireOperands(edit, 2);
                if (opcode != Opcodes.MULTIANEWARRAY) {
                    throw new IllegalArgumentException("multiarray edit requires MULTIANEWARRAY");
                }
                yield new MultiANewArrayInsnNode(operands.get(0),
                        Integer.parseInt(operands.get(1)));
            }
            case "jump" -> {
                requireOperands(edit, 1);
                if (!isJumpOpcode(opcode)) {
                    throw new IllegalArgumentException("jump edit requires a conditional or goto opcode");
                }
                int targetIndex = Integer.parseInt(operands.get(0));
                yield new JumpInsnNode(opcode, labelAtInstruction(targetMethod, targetIndex));
            }
            default -> throw new IllegalArgumentException(
                    "unsupported instruction-edit operation: " + edit.operation());
        };
    }

    private static boolean isJumpOpcode(int opcode) {
        return opcode >= Opcodes.IFEQ && opcode <= Opcodes.IF_ACMPNE
                || opcode == Opcodes.GOTO || opcode == Opcodes.JSR
                || opcode == Opcodes.IFNULL || opcode == Opcodes.IFNONNULL;
    }

    private static LabelNode labelAtInstruction(MethodNode method, int targetIndex) {
        AbstractInsnNode target = instructionAt(method, targetIndex);
        boolean hasFrame = false;
        for (AbstractInsnNode node = target.getPrevious(); node != null; node = node.getPrevious()) {
            if (node instanceof LabelNode label) {
                if (!hasFrame) {
                    throw new IllegalArgumentException("jump target instruction has no existing frame: "
                            + targetIndex);
                }
                return label;
            }
            hasFrame |= node instanceof FrameNode;
            if (node.getOpcode() >= 0) {
                break;
            }
        }
        throw new IllegalArgumentException("jump target instruction has no existing label: "
                + targetIndex);
    }

    private static Object ldcConstant(String kind, String value) {
        return switch (kind) {
            case "int" -> Integer.valueOf(value);
            case "long" -> Long.valueOf(value);
            case "float" -> Float.valueOf(value);
            case "double" -> Double.valueOf(value);
            case "string" -> value;
            case "class" -> value.startsWith("[")
                    ? Type.getType(value) : Type.getObjectType(value);
            case "methodtype" -> Type.getMethodType(value);
            default -> throw new IllegalArgumentException("unsupported ldc constant kind: " + kind);
        };
    }

    private static int opcodeValue(String name) {
        try {
            Field field = Opcodes.class.getField(name);
            return field.getInt(null);
        } catch (ReflectiveOperationException error) {
            throw new IllegalArgumentException("unknown ASM opcode: " + name, error);
        }
    }

    private static boolean isOperandlessOpcode(int opcode) {
        return opcode >= 0x00 && opcode <= 0x0f
                || opcode >= 0x1a && opcode <= 0x35
                || opcode >= 0x3b && opcode <= 0x83
                || opcode >= 0x85 && opcode <= 0x98
                || opcode >= 0xac && opcode <= 0xb1
                || opcode == 0xbe || opcode == 0xbf || opcode == 0xc2 || opcode == 0xc3;
    }

    private static void requireOperands(InstructionEdit edit, int count) {
        if (edit.operands().size() != count) {
            throw new IllegalArgumentException("instruction edit " + edit.operation()
                    + " expects " + count + " operands");
        }
    }

    private static boolean inlineLegacySubroutines(ClassNode ownerClass) {
        boolean changed = false;
        for (int index = 0; index < ownerClass.methods.size(); index++) {
            MethodNode method = ownerClass.methods.get(index);
            boolean hasSubroutine = false;
            for (AbstractInsnNode instruction = method.instructions.getFirst(); instruction != null;
                    instruction = instruction.getNext()) {
                if (instruction.getOpcode() == Opcodes.JSR
                        || instruction.getOpcode() == JSR_W
                        || instruction.getOpcode() == Opcodes.RET) {
                    hasSubroutine = true;
                    break;
                }
            }
            if (!hasSubroutine) {
                continue;
            }

            MethodNode inlined = new MethodNode(method.access, method.name, method.desc,
                    method.signature, method.exceptions.toArray(String[]::new));
            JSRInlinerAdapter inliner = new JSRInlinerAdapter(inlined, method.access,
                    method.name, method.desc, method.signature,
                    method.exceptions.toArray(String[]::new));
            method.accept(inliner);
            ownerClass.methods.set(index, inlined);
            changed = true;
        }
        return changed;
    }

    private static boolean isSupportedCallSite(InvokeDynamicInsnNode dynamic) {
        if (dynamic.bsm.getOwner().equals(CONCAT_FACTORY)) {
            return dynamic.bsm.getName().equals("makeConcat")
                    || dynamic.bsm.getName().equals("makeConcatWithConstants");
        }
        return dynamic.bsm.getOwner().equals(LAMBDA_METAFACTORY)
                && parseLambdaMetadata(dynamic) != null;
    }

    private static boolean isSupportedStaticBootstrap(InvokeDynamicInsnNode dynamic) {
        return dynamic.bsm.getTag() == Opcodes.H_INVOKESTATIC;
    }

    private static String uniqueFieldName(ClassNode ownerClass, String baseName) {
        String candidate = baseName;
        int suffix = 0;
        while (hasField(ownerClass, candidate)) {
            candidate = baseName + "$" + ++suffix;
        }
        return candidate;
    }

    private static boolean hasField(ClassNode ownerClass, String name) {
        for (FieldNode field : ownerClass.fields) {
            if (field.name.equals(name)) {
                return true;
            }
        }
        return false;
    }

    private static String uniqueMethodName(ClassNode ownerClass, String baseName,
                                           String descriptor) {
        String candidate = baseName;
        int suffix = 0;
        while (hasMethod(ownerClass, candidate, descriptor)) {
            candidate = baseName + "$" + ++suffix;
        }
        return candidate;
    }

    private static boolean hasMethod(ClassNode ownerClass, String name, String descriptor) {
        for (MethodNode method : ownerClass.methods) {
            if (method.name.equals(name) && method.desc.equals(descriptor)) {
                return true;
            }
        }
        return false;
    }

    private static MethodNode makeDynamicDispatchMethod(ClassNode ownerClass,
                                                        InvokeDynamicInsnNode dynamic,
                                                        String methodName,
                                                        String bootstrapMethodName,
                                                        String fieldName,
                                                        String invokeMethodName) {
        MethodNode method = new MethodNode(Opcodes.ACC_PRIVATE | Opcodes.ACC_STATIC
                | Opcodes.ACC_SYNTHETIC, methodName, dynamic.desc, null, null);
        LabelNode ready = new LabelNode();
        method.instructions.add(new FieldInsnNode(Opcodes.GETSTATIC, ownerClass.name,
                fieldName, "L" + CALL_SITE + ";"));
        method.instructions.add(new JumpInsnNode(Opcodes.IFNONNULL, ready));
        method.instructions.add(new MethodInsnNode(Opcodes.INVOKESTATIC, ownerClass.name,
                bootstrapMethodName, "()V", false));
        method.instructions.add(ready);
        method.instructions.add(new FrameNode(Opcodes.F_SAME, 0, null, 0, null));
        method.instructions.add(new FieldInsnNode(Opcodes.GETSTATIC, ownerClass.name,
                fieldName, "L" + CALL_SITE + ";"));
        method.instructions.add(new MethodInsnNode(Opcodes.INVOKEVIRTUAL, CALL_SITE,
                "getTarget", "()Ljava/lang/invoke/MethodHandle;", false));
        Type[] arguments = Type.getArgumentTypes(dynamic.desc);
        pushInt(method.instructions, arguments.length);
        method.instructions.add(new TypeInsnNode(Opcodes.ANEWARRAY, OBJECT));
        int local = 0;
        for (int index = 0; index < arguments.length; index++) {
            Type argument = arguments[index];
            method.instructions.add(new InsnNode(Opcodes.DUP));
            pushInt(method.instructions, index);
            method.instructions.add(new VarInsnNode(argument.getOpcode(Opcodes.ILOAD), local));
            box(method.instructions, argument);
            method.instructions.add(new InsnNode(Opcodes.AASTORE));
            local += argument.getSize();
        }
        method.instructions.add(new MethodInsnNode(Opcodes.INVOKESTATIC, ownerClass.name,
                invokeMethodName, "(L" + METHOD_HANDLE
                        + ";[Ljava/lang/Object;)Ljava/lang/Object;", false));
        Type returnType = Type.getReturnType(dynamic.desc);
        appendHandleReturn(method.instructions, returnType);
        method.instructions.add(new InsnNode(returnType.getOpcode(Opcodes.IRETURN)));
        method.maxLocals = local;
        return method;
    }

    private static void appendHandleReturn(InsnList instructions, Type returnType) {
        if (returnType.getSort() == Type.VOID) {
            instructions.add(new InsnNode(Opcodes.POP));
            return;
        }
        if (returnType.getSort() <= Type.DOUBLE) {
            String owner = wrapper(returnType);
            instructions.add(new TypeInsnNode(Opcodes.CHECKCAST, owner));
            String method = switch (returnType.getSort()) {
                case Type.BOOLEAN -> "booleanValue";
                case Type.CHAR -> "charValue";
                case Type.BYTE -> "byteValue";
                case Type.SHORT -> "shortValue";
                case Type.INT -> "intValue";
                case Type.FLOAT -> "floatValue";
                case Type.LONG -> "longValue";
                case Type.DOUBLE -> "doubleValue";
                default -> throw new IllegalArgumentException("unsupported handle return type: "
                        + returnType);
            };
            instructions.add(new MethodInsnNode(Opcodes.INVOKEVIRTUAL, owner, method,
                    "()" + returnType.getDescriptor(), false));
            return;
        }
        String checkcastType = returnType.getSort() == Type.ARRAY
                ? returnType.getDescriptor() : returnType.getInternalName();
        instructions.add(new TypeInsnNode(Opcodes.CHECKCAST, checkcastType));
    }

    private static MethodNode makeBootstrapMethod(ClassNode ownerClass,
                                                  InvokeDynamicInsnNode dynamic,
                                                  String methodName,
                                                  String fieldName,
                                                  String invokeMethodName) {
        MethodNode method = new MethodNode(Opcodes.ACC_PRIVATE | Opcodes.ACC_STATIC
                | Opcodes.ACC_SYNTHETIC | Opcodes.ACC_SYNCHRONIZED,
                methodName, "()V", null, null);
        LabelNode ready = new LabelNode();
        method.instructions.add(new FieldInsnNode(Opcodes.GETSTATIC, ownerClass.name,
                fieldName, "L" + CALL_SITE + ";"));
        method.instructions.add(new JumpInsnNode(Opcodes.IFNONNULL, ready));
        appendBootstrapResolution(method.instructions, ownerClass.name, dynamic, fieldName,
                invokeMethodName);
        method.instructions.add(ready);
        method.instructions.add(new FrameNode(Opcodes.F_SAME, 0, null, 0, null));
        method.instructions.add(new InsnNode(Opcodes.RETURN));
        method.maxLocals = 1;
        return method;
    }

    private static void appendBootstrapResolution(InsnList instructions, String caller,
                                                  InvokeDynamicInsnNode dynamic,
                                                  String fieldName,
                                                  String invokeMethodName) {
        Type[] bootstrapParameters = Type.getArgumentTypes(dynamic.bsm.getDesc());
        if (bootstrapParameters.length == dynamic.bsmArgs.length + 3) {
            instructions.add(new MethodInsnNode(Opcodes.INVOKESTATIC, METHOD_HANDLES,
                    "lookup", "()Ljava/lang/invoke/MethodHandles$Lookup;", false));
            instructions.add(new LdcInsnNode(dynamic.name));
            appendMethodType(instructions, dynamic.desc, caller);
            for (int index = 0; index < dynamic.bsmArgs.length; index++) {
                appendBootstrapArgument(instructions, dynamic.bsmArgs[index], caller);
                emitAdapt(instructions, Type.getType(Object.class),
                        bootstrapParameters[index + 3]);
            }
            instructions.add(new MethodInsnNode(Opcodes.INVOKESTATIC, dynamic.bsm.getOwner(),
                    dynamic.bsm.getName(), dynamic.bsm.getDesc(), dynamic.bsm.isInterface()));
            instructions.add(new TypeInsnNode(Opcodes.CHECKCAST, CALL_SITE));
            instructions.add(new FieldInsnNode(Opcodes.PUTSTATIC, caller, fieldName,
                    "L" + CALL_SITE + ";"));
            return;
        }

        int argumentCount = dynamic.bsmArgs.length + 3;
        pushInt(instructions, argumentCount);
        instructions.add(new TypeInsnNode(Opcodes.ANEWARRAY, OBJECT));
        putArrayValue(instructions, 0, new MethodInsnNode(Opcodes.INVOKESTATIC,
                METHOD_HANDLES, "lookup", "()Ljava/lang/invoke/MethodHandles$Lookup;", false));
        putArrayValue(instructions, 1, new LdcInsnNode(dynamic.name));
        InsnList methodType = new InsnList();
        appendMethodType(methodType, dynamic.desc, caller);
        putArrayValue(instructions, 2, methodType);
        for (int index = 0; index < dynamic.bsmArgs.length; index++) {
            InsnList value = new InsnList();
            appendBootstrapArgument(value, dynamic.bsmArgs[index], caller);
            putArrayValue(instructions, index + 3, value);
        }
        instructions.add(new MethodInsnNode(Opcodes.INVOKESTATIC, ARRAYS, "asList",
                "([Ljava/lang/Object;)Ljava/util/List;", false));
        instructions.add(new MethodInsnNode(Opcodes.INVOKEINTERFACE, LIST, "toArray",
                "()[Ljava/lang/Object;", true));
        instructions.add(new MethodInsnNode(Opcodes.INVOKESTATIC, METHOD_HANDLES, "lookup",
                "()Ljava/lang/invoke/MethodHandles$Lookup;", false));
        appendImplementationHandle(instructions, dynamic.bsm, caller);
        instructions.add(new InsnNode(Opcodes.SWAP));
        instructions.add(new MethodInsnNode(Opcodes.INVOKESTATIC, caller, invokeMethodName,
                "(L" + METHOD_HANDLE + ";[Ljava/lang/Object;)Ljava/lang/Object;", false));
        instructions.add(new TypeInsnNode(Opcodes.CHECKCAST, CALL_SITE));
        instructions.add(new FieldInsnNode(Opcodes.PUTSTATIC, caller, fieldName,
                "L" + CALL_SITE + ";"));
    }

    private static MethodNode makeReflectiveInvokeHelper(String methodName) {
        String methodDescriptor = "(L" + METHOD_HANDLE + ";[Ljava/lang/Object;)Ljava/lang/Object;";
        MethodNode method = new MethodNode(Opcodes.ACC_PRIVATE | Opcodes.ACC_STATIC
                | Opcodes.ACC_SYNTHETIC, methodName, methodDescriptor, null,
                new String[] {"java/lang/Throwable"});
        LabelNode instanceCall = new LabelNode();
        LabelNode staticInvokeStart = new LabelNode();
        LabelNode staticInvokeEnd = new LabelNode();
        LabelNode instanceInvokeStart = new LabelNode();
        LabelNode instanceInvokeEnd = new LabelNode();
        LabelNode invocationFailure = new LabelNode();
        method.instructions.add(new MethodInsnNode(Opcodes.INVOKESTATIC, METHOD_HANDLES,
                "lookup", "()L" + LOOKUP + ";", false));
        method.instructions.add(new VarInsnNode(Opcodes.ASTORE, 2));
        method.instructions.add(new VarInsnNode(Opcodes.ALOAD, 2));
        method.instructions.add(new VarInsnNode(Opcodes.ALOAD, 0));
        method.instructions.add(new MethodInsnNode(Opcodes.INVOKEVIRTUAL, LOOKUP,
                "revealDirect", "(L" + METHOD_HANDLE + ";)Ljava/lang/invoke/MethodHandleInfo;",
                false));
        method.instructions.add(new VarInsnNode(Opcodes.ASTORE, 3));
        method.instructions.add(new VarInsnNode(Opcodes.ALOAD, 3));
        method.instructions.add(new LdcInsnNode(Type.getObjectType("java/lang/reflect/Method")));
        method.instructions.add(new VarInsnNode(Opcodes.ALOAD, 2));
        method.instructions.add(new MethodInsnNode(Opcodes.INVOKEINTERFACE,
                "java/lang/invoke/MethodHandleInfo", "reflectAs",
                "(Ljava/lang/Class;L" + LOOKUP + ";)Ljava/lang/reflect/Member;", true));
        method.instructions.add(new TypeInsnNode(Opcodes.CHECKCAST, "java/lang/reflect/Method"));
        method.instructions.add(new VarInsnNode(Opcodes.ASTORE, 4));
        method.instructions.add(new VarInsnNode(Opcodes.ALOAD, 3));
        method.instructions.add(new MethodInsnNode(Opcodes.INVOKEINTERFACE,
                "java/lang/invoke/MethodHandleInfo", "getReferenceKind", "()I", true));
        method.instructions.add(new VarInsnNode(Opcodes.ISTORE, 5));
        method.instructions.add(new VarInsnNode(Opcodes.ILOAD, 5));
        method.instructions.add(new IntInsnNode(Opcodes.BIPUSH, Opcodes.H_INVOKESTATIC));
        method.instructions.add(new JumpInsnNode(Opcodes.IF_ICMPNE, instanceCall));
        method.instructions.add(new VarInsnNode(Opcodes.ALOAD, 4));
        method.instructions.add(new InsnNode(Opcodes.ACONST_NULL));
        method.instructions.add(new VarInsnNode(Opcodes.ALOAD, 1));
        method.instructions.add(staticInvokeStart);
        method.instructions.add(new MethodInsnNode(Opcodes.INVOKEVIRTUAL, "java/lang/reflect/Method",
                "invoke", "(Ljava/lang/Object;[Ljava/lang/Object;)Ljava/lang/Object;", false));
        method.instructions.add(staticInvokeEnd);
        method.instructions.add(new InsnNode(Opcodes.ARETURN));
        method.instructions.add(instanceCall);
        method.instructions.add(new FrameNode(Opcodes.F_FULL, 6,
                new Object[] {METHOD_HANDLE, "[Ljava/lang/Object;", LOOKUP,
                        "java/lang/invoke/MethodHandleInfo", "java/lang/reflect/Method",
                        Opcodes.INTEGER}, 0, null));
        method.instructions.add(new VarInsnNode(Opcodes.ALOAD, 4));
        method.instructions.add(new VarInsnNode(Opcodes.ALOAD, 1));
        method.instructions.add(new InsnNode(Opcodes.ICONST_0));
        method.instructions.add(new InsnNode(Opcodes.AALOAD));
        method.instructions.add(new VarInsnNode(Opcodes.ALOAD, 1));
        method.instructions.add(new InsnNode(Opcodes.ICONST_1));
        method.instructions.add(new VarInsnNode(Opcodes.ALOAD, 1));
        method.instructions.add(new InsnNode(Opcodes.ARRAYLENGTH));
        method.instructions.add(new MethodInsnNode(Opcodes.INVOKESTATIC, ARRAYS,
                "copyOfRange", "([Ljava/lang/Object;II)[Ljava/lang/Object;", false));
        method.instructions.add(instanceInvokeStart);
        method.instructions.add(new MethodInsnNode(Opcodes.INVOKEVIRTUAL, "java/lang/reflect/Method",
                "invoke", "(Ljava/lang/Object;[Ljava/lang/Object;)Ljava/lang/Object;", false));
        method.instructions.add(instanceInvokeEnd);
        method.instructions.add(new InsnNode(Opcodes.ARETURN));
        method.instructions.add(invocationFailure);
        method.instructions.add(new FrameNode(Opcodes.F_FULL, 2,
                new Object[] {METHOD_HANDLE, "[Ljava/lang/Object;", LOOKUP,
                        "java/lang/invoke/MethodHandleInfo", "java/lang/reflect/Method",
                        Opcodes.INTEGER}, 1,
                new Object[] {"java/lang/reflect/InvocationTargetException"}));
        method.instructions.add(new MethodInsnNode(Opcodes.INVOKEVIRTUAL,
                "java/lang/reflect/InvocationTargetException", "getCause",
                "()Ljava/lang/Throwable;", false));
        method.instructions.add(new InsnNode(Opcodes.ATHROW));
        method.tryCatchBlocks.add(new TryCatchBlockNode(staticInvokeStart, staticInvokeEnd,
                invocationFailure, "java/lang/reflect/InvocationTargetException"));
        method.tryCatchBlocks.add(new TryCatchBlockNode(instanceInvokeStart, instanceInvokeEnd,
                invocationFailure, "java/lang/reflect/InvocationTargetException"));
        method.maxLocals = 6;
        return method;
    }

    private static void putArrayValue(InsnList instructions, int index, AbstractInsnNode value) {
        instructions.add(new InsnNode(Opcodes.DUP));
        pushInt(instructions, index);
        instructions.add(value);
        instructions.add(new InsnNode(Opcodes.AASTORE));
    }

    private static void putArrayValue(InsnList instructions, int index, InsnList value) {
        instructions.add(new InsnNode(Opcodes.DUP));
        pushInt(instructions, index);
        instructions.add(value);
        instructions.add(new InsnNode(Opcodes.AASTORE));
    }

    private static void appendBootstrapArgument(InsnList instructions, Object value,
                                                String caller) {
        if (value instanceof Handle handle) {
            instructions.add(new MethodInsnNode(Opcodes.INVOKESTATIC, METHOD_HANDLES,
                    "lookup", "()Ljava/lang/invoke/MethodHandles$Lookup;", false));
            appendImplementationHandle(instructions, handle, caller);
            return;
        }
        if (value instanceof Type type && type.getSort() == Type.METHOD) {
            appendMethodType(instructions, type.getDescriptor(), caller);
            return;
        }
        instructions.add(new LdcInsnNode(value));
        if (value instanceof Integer) {
            box(instructions, Type.INT_TYPE);
        } else if (value instanceof Float) {
            box(instructions, Type.FLOAT_TYPE);
        } else if (value instanceof Long) {
            box(instructions, Type.LONG_TYPE);
        } else if (value instanceof Double) {
            box(instructions, Type.DOUBLE_TYPE);
        }
    }

    private static LambdaMetadata parseLambdaMetadata(InvokeDynamicInsnNode dynamic) {
        Object[] arguments = dynamic.bsmArgs;
        if (dynamic.bsm.getName().equals("metafactory")) {
            if (arguments.length != 3 || !(arguments[0] instanceof Type samType)
                    || samType.getSort() != Type.METHOD
                    || !(arguments[1] instanceof Handle)
                    || !(arguments[2] instanceof Type instantiatedType)
                    || instantiatedType.getSort() != Type.METHOD) {
                return null;
            }
            return new LambdaMetadata(false, List.of(), List.of());
        }
        if (!dynamic.bsm.getName().equals("altMetafactory") || arguments.length < 4
                || !(arguments[0] instanceof Type samType) || samType.getSort() != Type.METHOD
                || !(arguments[1] instanceof Handle)
                || !(arguments[2] instanceof Type instantiatedType)
                || instantiatedType.getSort() != Type.METHOD
                || !(arguments[3] instanceof Integer flags)) {
            return null;
        }

        final int serializableFlag = 1;
        final int markersFlag = 2;
        final int bridgesFlag = 4;
        if ((flags & ~(serializableFlag | markersFlag | bridgesFlag)) != 0) {
            return null;
        }
        boolean serializable = (flags & serializableFlag) != 0;
        List<String> markerInterfaces = new ArrayList<>();
        List<Type> bridgeTypes = new ArrayList<>();
        int cursor = 4;
        if ((flags & markersFlag) != 0) {
            if (cursor >= arguments.length || !(arguments[cursor++] instanceof Integer count)
                    || count < 0 || count > arguments.length - cursor) {
                return null;
            }
            for (int index = 0; index < count; index++) {
                if (!(arguments[cursor++] instanceof Type marker)
                        || marker.getSort() != Type.OBJECT) {
                    return null;
                }
                markerInterfaces.add(marker.getInternalName());
            }
        }
        if ((flags & bridgesFlag) != 0) {
            if (cursor >= arguments.length || !(arguments[cursor++] instanceof Integer count)
                    || count < 0 || count > arguments.length - cursor) {
                return null;
            }
            for (int index = 0; index < count; index++) {
                if (!(arguments[cursor++] instanceof Type bridge)
                        || bridge.getSort() != Type.METHOD
                        || Type.getArgumentTypes(bridge.getDescriptor()).length
                        != Type.getArgumentTypes(samType.getDescriptor()).length) {
                    return null;
                }
                bridgeTypes.add(bridge);
            }
        }
        if (cursor != arguments.length) {
            return null;
        }
        return new LambdaMetadata(serializable, markerInterfaces, bridgeTypes);
    }

    private record LambdaMetadata(boolean serializable, List<String> markerInterfaces,
                                  List<Type> bridgeTypes) {
    }

    private static int localEnd(InvokeDynamicInsnNode dynamic, MethodNode method, int firstLocal) {
        int end = firstLocal;
        for (Type argument : Type.getArgumentTypes(dynamic.desc)) {
            end += argument.getSize();
        }
        return Math.max(end, method.maxLocals);
    }

    private static boolean lowerMethodHandleInvocations(ClassNode ownerClass) {
        boolean changed = false;
        for (MethodNode method : new ArrayList<>(ownerClass.methods)) {
            Frame<SourceValue>[] frames;
            try {
                frames = new Analyzer<>(new SourceInterpreter()).analyze(ownerClass.name, method);
            } catch (AnalyzerException error) {
                throw new IllegalArgumentException("cannot analyze method-handle calls in "
                        + ownerClass.name + "." + method.name + method.desc, error);
            }
            AbstractInsnNode[] instructions = method.instructions.toArray();
            for (int index = 0; index < instructions.length; index++) {
                AbstractInsnNode instruction = instructions[index];
                if (!(instruction instanceof MethodInsnNode call)
                        || !call.owner.equals(METHOD_HANDLE)
                        || !(call.name.equals("invokeExact") || call.name.equals("invoke")
                        || call.name.equals("invokeWithArguments"))) {
                    continue;
                }
                Frame<SourceValue> frame = frames[index];
                if (frame == null) {
                    continue;
                }
                Type[] callArguments = Type.getArgumentTypes(call.desc);
                int receiverStackIndex = frame.getStackSize() - callArguments.length - 1;
                if (receiverStackIndex < 0) {
                    continue;
                }
                Handle target = resolveHandle(ownerClass, frame.getStack(receiverStackIndex));
                if (target == null) {
                    continue;
                }
                Type[] targetArguments = handleParameterTypes(target);
                Type targetReturn = handleReturnType(target);
                if (call.name.equals("invokeExact")
                        && !Type.getMethodType(call.desc).equals(
                        Type.getMethodType(targetReturn, targetArguments))) {
                    continue;
                }
                if (call.name.equals("invokeWithArguments")
                        && (callArguments.length != 1
                        || !callArguments[0].getDescriptor().equals("[Ljava/lang/Object;"))) {
                    continue;
                }
                if (call.name.equals("invoke") && callArguments.length != targetArguments.length) {
                    continue;
                }
                Handle effectiveTarget = addPrivateAccessBridge(ownerClass, target);
                method.instructions.insertBefore(instruction,
                        lowerDirectHandleCall(method, call, effectiveTarget, callArguments,
                                targetArguments, targetReturn));
                method.instructions.remove(instruction);
                changed = true;
            }
        }
        return changed;
    }

    private static Handle resolveHandle(ClassNode ownerClass, SourceValue value) {
        if (value == null || value.insns.size() != 1) {
            return null;
        }
        AbstractInsnNode source = value.insns.iterator().next();
        if (source instanceof LdcInsnNode constant && constant.cst instanceof Handle handle) {
            return handle;
        }
        if (!(source instanceof MethodInsnNode call) || call.getOpcode() != Opcodes.INVOKESTATIC
                || !call.owner.equals(ownerClass.name)) {
            return null;
        }
        MethodNode producer = null;
        for (MethodNode method : ownerClass.methods) {
            if (method.name.equals(call.name) && method.desc.equals(call.desc)) {
                producer = method;
                break;
            }
        }
        if (producer == null) {
            return null;
        }
        Handle found = null;
        for (AbstractInsnNode instruction : producer.instructions) {
            if (instruction instanceof LdcInsnNode constant && constant.cst instanceof Handle handle) {
                if (found != null) {
                    return null;
                }
                found = handle;
            } else if (instruction.getOpcode() >= 0 && instruction.getOpcode() != Opcodes.ARETURN
                    && instruction.getOpcode() != Opcodes.NOP) {
                return null;
            }
        }
        return found;
    }

    private static InsnList lowerDirectHandleCall(MethodNode method, MethodInsnNode call,
                                                  Handle handle, Type[] callArguments,
                                                  Type[] targetArguments, Type targetReturn) {
        InsnList result = new InsnList();
        int[] locals = new int[callArguments.length];
        int nextLocal = method.maxLocals;
        for (int index = 0; index < callArguments.length; index++) {
            locals[index] = nextLocal;
            nextLocal += callArguments[index].getSize();
        }
        for (int index = callArguments.length - 1; index >= 0; index--) {
            result.add(new VarInsnNode(callArguments[index].getOpcode(Opcodes.ISTORE), locals[index]));
        }
        result.add(new InsnNode(Opcodes.POP));

        if (handle.getTag() == Opcodes.H_NEWINVOKESPECIAL) {
            result.add(new TypeInsnNode(Opcodes.NEW, handle.getOwner()));
            result.add(new InsnNode(Opcodes.DUP));
            appendDirectHandleArguments(result, call, callArguments, locals, targetArguments);
            result.add(new MethodInsnNode(Opcodes.INVOKESPECIAL, handle.getOwner(),
                    "<init>", handle.getDesc(), false));
        } else {
            appendDirectHandleArguments(result, call, callArguments, locals, targetArguments);
            int opcode = switch (handle.getTag()) {
                case Opcodes.H_INVOKESTATIC -> Opcodes.INVOKESTATIC;
                case Opcodes.H_INVOKEVIRTUAL -> Opcodes.INVOKEVIRTUAL;
                case Opcodes.H_INVOKEINTERFACE -> Opcodes.INVOKEINTERFACE;
                case Opcodes.H_INVOKESPECIAL -> Opcodes.INVOKESPECIAL;
                default -> throw new IllegalArgumentException("unsupported direct method-handle call kind: "
                        + handle.getTag());
            };
            result.add(new MethodInsnNode(opcode, handle.getOwner(), handle.getName(),
                    handle.getDesc(), handle.isInterface()));
        }
        Type callReturn = Type.getReturnType(call.desc);
        emitAdapt(result, targetReturn, callReturn);
        method.maxLocals = Math.max(method.maxLocals, nextLocal);
        return result;
    }

    private static void appendDirectHandleArguments(InsnList instructions, MethodInsnNode call,
                                                    Type[] callArguments, int[] locals,
                                                    Type[] targetArguments) {
        if (call.name.equals("invokeWithArguments")) {
            for (int index = 0; index < targetArguments.length; index++) {
                instructions.add(new VarInsnNode(Opcodes.ALOAD, locals[0]));
                pushInt(instructions, index);
                instructions.add(new InsnNode(Opcodes.AALOAD));
                emitAdapt(instructions, Type.getType(Object.class), targetArguments[index]);
            }
            return;
        }
        for (int index = 0; index < targetArguments.length; index++) {
            Type source = callArguments[index];
            instructions.add(new VarInsnNode(source.getOpcode(Opcodes.ILOAD), locals[index]));
            emitAdapt(instructions, source, targetArguments[index]);
        }
    }

    private static Type[] handleParameterTypes(Handle handle) {
        Type[] arguments = Type.getArgumentTypes(handle.getDesc());
        if (handle.getTag() != Opcodes.H_INVOKEVIRTUAL
                && handle.getTag() != Opcodes.H_INVOKEINTERFACE
                && handle.getTag() != Opcodes.H_INVOKESPECIAL) {
            return arguments;
        }
        Type[] withReceiver = new Type[arguments.length + 1];
        withReceiver[0] = Type.getObjectType(handle.getOwner());
        System.arraycopy(arguments, 0, withReceiver, 1, arguments.length);
        return withReceiver;
    }

    private static Type handleReturnType(Handle handle) {
        if (handle.getTag() == Opcodes.H_NEWINVOKESPECIAL) {
            return Type.getObjectType(handle.getOwner());
        }
        return Type.getReturnType(handle.getDesc());
    }

    private static InsnList lowerCallSite(InvokeDynamicInsnNode dynamic,
                                          int firstLocal, String helperName) {
        if (dynamic.bsm.getOwner().equals(LAMBDA_METAFACTORY)) {
            return lowerLambda(dynamic, firstLocal, helperName);
        }

        Type[] arguments = Type.getArgumentTypes(dynamic.desc);
        int[] locals = new int[arguments.length];
        int nextLocal = firstLocal;
        for (int index = 0; index < arguments.length; index++) {
            locals[index] = nextLocal;
            nextLocal += arguments[index].getSize();
        }

        InsnList result = new InsnList();
        for (int index = arguments.length - 1; index >= 0; index--) {
            result.add(new VarInsnNode(arguments[index].getOpcode(Opcodes.ISTORE), locals[index]));
        }
        result.add(new TypeInsnNode(Opcodes.NEW, STRING_BUILDER));
        result.add(new InsnNode(Opcodes.DUP));
        result.add(new MethodInsnNode(Opcodes.INVOKESPECIAL, STRING_BUILDER, "<init>", "()V", false));

        if (dynamic.bsm.getName().equals("makeConcat")) {
            for (int index = 0; index < arguments.length; index++) {
                appendArgument(result, arguments[index], locals[index]);
            }
        } else {
            appendRecipe(result, dynamic, arguments, locals);
        }

        result.add(new MethodInsnNode(Opcodes.INVOKEVIRTUAL, STRING_BUILDER, "toString",
                "()Ljava/lang/String;", false));
        return result;
    }

    private static InsnList lowerMethodConstant(Object constant, String owner) {
        InsnList result = new InsnList();
        if (constant instanceof Handle handle) {
            result.add(new MethodInsnNode(Opcodes.INVOKESTATIC, METHOD_HANDLES, "lookup",
                    "()Ljava/lang/invoke/MethodHandles$Lookup;", false));
            appendImplementationHandle(result, handle, owner);
        } else {
            appendMethodType(result, ((Type) constant).getDescriptor(), owner);
        }
        return result;
    }

    private static InsnList lowerLambda(InvokeDynamicInsnNode dynamic,
                                        int firstLocal, String helperName) {
        Type[] captures = Type.getArgumentTypes(dynamic.desc);
        int[] locals = new int[captures.length];
        int nextLocal = firstLocal;
        for (int index = 0; index < captures.length; index++) {
            locals[index] = nextLocal;
            nextLocal += captures[index].getSize();
        }

        InsnList result = new InsnList();
        for (int index = captures.length - 1; index >= 0; index--) {
            result.add(new VarInsnNode(captures[index].getOpcode(Opcodes.ISTORE), locals[index]));
        }

        result.add(new TypeInsnNode(Opcodes.NEW, helperName));
        result.add(new InsnNode(Opcodes.DUP));
        for (int index = 0; index < captures.length; index++) {
            result.add(new VarInsnNode(captures[index].getOpcode(Opcodes.ILOAD), locals[index]));
        }
        String constructorDescriptor = lambdaConstructorDescriptor(captures);
        result.add(new MethodInsnNode(Opcodes.INVOKESPECIAL, helperName, "<init>",
                constructorDescriptor, false));
        return result;
    }

    private static ClassNode makeLambdaClass(ClassNode ownerClass, String name,
                                             InvokeDynamicInsnNode dynamic,
                                             LambdaMetadata lambdaMetadata) {
        String interfaceName = Type.getReturnType(dynamic.desc).getInternalName();
        String methodName = dynamic.name;
        Type samType = (Type) dynamic.bsmArgs[0];
        Type instantiatedType = (Type) dynamic.bsmArgs[2];
        Type[] captures = Type.getArgumentTypes(dynamic.desc);
        Handle implementationHandle = (Handle) dynamic.bsmArgs[1];
        Handle effectiveHandle = addPrivateAccessBridge(ownerClass, implementationHandle);
        ClassNode node = new ClassNode();
        node.version = Opcodes.V1_8;
        node.access = Opcodes.ACC_PUBLIC | Opcodes.ACC_FINAL | Opcodes.ACC_SUPER | Opcodes.ACC_SYNTHETIC;
        node.name = name;
        node.superName = OBJECT;
        node.interfaces.add(interfaceName);
        for (String markerInterface : lambdaMetadata.markerInterfaces()) {
            if (!node.interfaces.contains(markerInterface)) {
                node.interfaces.add(markerInterface);
            }
        }
        if (lambdaMetadata.serializable() && !node.interfaces.contains("java/io/Serializable")) {
            node.interfaces.add("java/io/Serializable");
        }
        for (int index = 0; index < captures.length; index++) {
            node.fields.add(new FieldNode(
                    Opcodes.ACC_PRIVATE | Opcodes.ACC_FINAL, "capture$" + index,
                    captures[index].getDescriptor(), null, null));
        }

        String constructorDescriptor = lambdaConstructorDescriptor(captures);
        MethodNode constructor = new MethodNode(Opcodes.ACC_PUBLIC, "<init>",
                constructorDescriptor, null, null);
        constructor.instructions.add(new VarInsnNode(Opcodes.ALOAD, 0));
        constructor.instructions.add(new MethodInsnNode(Opcodes.INVOKESPECIAL, OBJECT, "<init>", "()V", false));
        int local = 1;
        for (int index = 0; index < captures.length; index++) {
            Type capture = captures[index];
            constructor.instructions.add(new VarInsnNode(Opcodes.ALOAD, 0));
            constructor.instructions.add(new VarInsnNode(capture.getOpcode(Opcodes.ILOAD), local));
            constructor.instructions.add(new FieldInsnNode(
                    Opcodes.PUTFIELD, name, "capture$" + index, capture.getDescriptor()));
            local += capture.getSize();
        }
        constructor.instructions.add(new InsnNode(Opcodes.RETURN));
        constructor.maxLocals = local;
        node.methods.add(constructor);

        MethodNode implementation = new MethodNode(Opcodes.ACC_PUBLIC | Opcodes.ACC_FINAL,
                methodName, samType.getDescriptor(), null, null);
        emitLambdaImplementation(implementation, name, captures,
                samType, instantiatedType, effectiveHandle);
        local = 1;
        for (Type argument : samType.getArgumentTypes()) {
            local += argument.getSize();
        }
        implementation.maxLocals = local;
        node.methods.add(implementation);

        for (Type bridgeType : lambdaMetadata.bridgeTypes()) {
            MethodNode bridge = new MethodNode(Opcodes.ACC_PUBLIC | Opcodes.ACC_FINAL
                    | Opcodes.ACC_BRIDGE | Opcodes.ACC_SYNTHETIC,
                    methodName, bridgeType.getDescriptor(), null, null);
            emitLambdaImplementation(bridge, name, captures,
                    bridgeType, instantiatedType, effectiveHandle);
            local = 1;
            for (Type argument : bridgeType.getArgumentTypes()) {
                local += argument.getSize();
            }
            bridge.maxLocals = local;
            node.methods.add(bridge);
        }
        if (lambdaMetadata.serializable()) {
            node.methods.add(makeWriteReplace(ownerClass.name, name, dynamic,
                    captures, implementationHandle));
        }
        return node;
    }

    private static MethodNode makeWriteReplace(String capturingClass, String helperName,
                                               InvokeDynamicInsnNode dynamic, Type[] captures,
                                               Handle implementationHandle) {
        Type functionalInterface = Type.getReturnType(dynamic.desc);
        Type samType = (Type) dynamic.bsmArgs[0];
        Type instantiatedType = (Type) dynamic.bsmArgs[2];
        MethodNode method = new MethodNode(Opcodes.ACC_PRIVATE | Opcodes.ACC_FINAL,
                "writeReplace", "()Ljava/lang/Object;", null, null);
        InsnList instructions = method.instructions;
        instructions.add(new TypeInsnNode(Opcodes.NEW, "java/lang/invoke/SerializedLambda"));
        instructions.add(new InsnNode(Opcodes.DUP));
        instructions.add(new LdcInsnNode(Type.getObjectType(capturingClass)));
        instructions.add(new LdcInsnNode(functionalInterface.getInternalName()));
        instructions.add(new LdcInsnNode(dynamic.name));
        instructions.add(new LdcInsnNode(samType.getDescriptor()));
        pushInt(instructions, implementationHandle.getTag());
        instructions.add(new LdcInsnNode(implementationHandle.getOwner()));
        instructions.add(new LdcInsnNode(implementationHandle.getName()));
        instructions.add(new LdcInsnNode(implementationHandle.getDesc()));
        instructions.add(new LdcInsnNode(instantiatedType.getDescriptor()));
        pushInt(instructions, captures.length);
        instructions.add(new TypeInsnNode(Opcodes.ANEWARRAY,
                "java/lang/Object"));
        for (int index = 0; index < captures.length; index++) {
            instructions.add(new InsnNode(Opcodes.DUP));
            pushInt(instructions, index);
            instructions.add(new VarInsnNode(Opcodes.ALOAD, 0));
            instructions.add(new FieldInsnNode(
                    Opcodes.GETFIELD, helperName, "capture$" + index,
                    captures[index].getDescriptor()));
            emitAdapt(instructions, captures[index], Type.getType(Object.class));
            instructions.add(new InsnNode(Opcodes.AASTORE));
        }
        instructions.add(new MethodInsnNode(Opcodes.INVOKESPECIAL,
                "java/lang/invoke/SerializedLambda", "<init>",
                "(Ljava/lang/Class;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;I"
                        + "Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;"
                        + "[Ljava/lang/Object;)V", false));
        instructions.add(new InsnNode(Opcodes.ARETURN));
        method.maxLocals = 1;
        return method;
    }

    private static String lambdaConstructorDescriptor(Type[] captures) {
        StringBuilder descriptor = new StringBuilder("(");
        for (Type capture : captures) {
            descriptor.append(capture.getDescriptor());
        }
        return descriptor.append(")V").toString();
    }

    private static Handle addPrivateAccessBridge(ClassNode ownerClass, Handle handle) {
        boolean special = handle.getTag() == Opcodes.H_INVOKESPECIAL;
        MethodNode target = null;
        if (handle.getOwner().equals(ownerClass.name)) {
            for (MethodNode method : ownerClass.methods) {
                if (method.name.equals(handle.getName()) && method.desc.equals(handle.getDesc())) {
                    target = method;
                    break;
                }
            }
        }
        boolean privateTarget = target != null && (target.access & Opcodes.ACC_PRIVATE) != 0;
        if (!special && !privateTarget) {
            return handle;
        }

        Type methodType = Type.getMethodType(handle.getDesc());
        Type[] targetArguments = methodType.getArgumentTypes();
        boolean isStatic = handle.getTag() == Opcodes.H_INVOKESTATIC;
        String bridgeDescriptor = handle.getDesc();
        if (!isStatic) {
            Type[] bridgeArguments = new Type[targetArguments.length + 1];
            bridgeArguments[0] = Type.getObjectType(ownerClass.name);
            System.arraycopy(targetArguments, 0, bridgeArguments, 1, targetArguments.length);
            bridgeDescriptor = Type.getMethodDescriptor(methodType.getReturnType(), bridgeArguments);
        }
        String bridgeName = "$$E629LambdaAccess$" + ownerClass.methods.size();
        MethodNode bridge = new MethodNode(Opcodes.ACC_STATIC | Opcodes.ACC_SYNTHETIC,
                bridgeName, bridgeDescriptor, null, null);
        Type[] bridgeArguments = Type.getArgumentTypes(bridgeDescriptor);
        int local = 0;
        for (Type argument : bridgeArguments) {
            bridge.instructions.add(new VarInsnNode(argument.getOpcode(Opcodes.ILOAD), local));
            local += argument.getSize();
        }
        int opcode = switch (handle.getTag()) {
            case Opcodes.H_INVOKESTATIC -> Opcodes.INVOKESTATIC;
            case Opcodes.H_INVOKEINTERFACE -> Opcodes.INVOKEINTERFACE;
            case Opcodes.H_INVOKEVIRTUAL -> Opcodes.INVOKEVIRTUAL;
            case Opcodes.H_INVOKESPECIAL -> Opcodes.INVOKESPECIAL;
            default -> throw new IllegalArgumentException("unsupported private lambda handle: " + handle);
        };
        bridge.instructions.add(new MethodInsnNode(opcode, handle.getOwner(), handle.getName(),
                handle.getDesc(), handle.isInterface()));
        bridge.instructions.add(new InsnNode(methodType.getReturnType().getOpcode(Opcodes.IRETURN)));
        bridge.maxLocals = local;
        ownerClass.methods.add(bridge);
        boolean ownerIsInterface = (ownerClass.access & Opcodes.ACC_INTERFACE) != 0;
        return new Handle(Opcodes.H_INVOKESTATIC, ownerClass.name, bridgeName,
                bridgeDescriptor, ownerIsInterface);
    }

    private static void emitLambdaImplementation(MethodNode method, String helperName, Type[] captures,
                                                Type samType, Type instantiatedType,
                                                Handle handle) {
        Type[] erasedArguments = samType.getArgumentTypes();
        Type[] instantiatedArguments = instantiatedType.getArgumentTypes();
        if (erasedArguments.length != instantiatedArguments.length) {
            throw new IllegalArgumentException("lambda SAM arity differs from instantiated method type");
        }
        Type methodType = Type.getMethodType(handle.getDesc());
        Type[] implementationArguments = methodType.getArgumentTypes();
        int tag = handle.getTag();
        boolean hasReceiver = tag == Opcodes.H_INVOKEVIRTUAL
                || tag == Opcodes.H_INVOKEINTERFACE || tag == Opcodes.H_INVOKESPECIAL;
        boolean isConstructor = tag == Opcodes.H_NEWINVOKESPECIAL;
        Type[] effectiveArguments = implementationArguments;
        if (hasReceiver) {
            Type[] withReceiver = new Type[implementationArguments.length + 1];
            withReceiver[0] = Type.getObjectType(handle.getOwner());
            System.arraycopy(implementationArguments, 0, withReceiver, 1, implementationArguments.length);
            effectiveArguments = withReceiver;
        }
        if (effectiveArguments.length != captures.length + instantiatedArguments.length) {
            throw new IllegalArgumentException("lambda implementation arity does not match captures and SAM arguments");
        }

        int local = 1;
        int[] argumentLocals = new int[erasedArguments.length];
        for (int index = 0; index < erasedArguments.length; index++) {
            argumentLocals[index] = local;
            local += erasedArguments[index].getSize();
        }
        if (isConstructor) {
            method.instructions.add(new TypeInsnNode(Opcodes.NEW, handle.getOwner()));
            method.instructions.add(new InsnNode(Opcodes.DUP));
        }
        for (int index = 0; index < effectiveArguments.length; index++) {
            Type target = effectiveArguments[index];
            if (index < captures.length) {
                method.instructions.add(new VarInsnNode(Opcodes.ALOAD, 0));
                method.instructions.add(new FieldInsnNode(
                        Opcodes.GETFIELD, helperName, "capture$" + index,
                        captures[index].getDescriptor()));
                emitAdapt(method.instructions, captures[index], target);
            } else {
                int argumentIndex = index - captures.length;
                Type erased = erasedArguments[argumentIndex];
                Type instantiated = instantiatedArguments[argumentIndex];
                method.instructions.add(new VarInsnNode(erased.getOpcode(Opcodes.ILOAD),
                        argumentLocals[argumentIndex]));
                emitAdapt(method.instructions, erased, instantiated);
                emitAdapt(method.instructions, instantiated, target);
            }
        }

        if (isConstructor) {
            method.instructions.add(new MethodInsnNode(Opcodes.INVOKESPECIAL, handle.getOwner(),
                    "<init>", handle.getDesc(), false));
        } else {
            int opcode = switch (tag) {
                case Opcodes.H_INVOKESTATIC -> Opcodes.INVOKESTATIC;
                case Opcodes.H_INVOKEVIRTUAL -> Opcodes.INVOKEVIRTUAL;
                case Opcodes.H_INVOKEINTERFACE -> Opcodes.INVOKEINTERFACE;
                case Opcodes.H_INVOKESPECIAL -> Opcodes.INVOKESPECIAL;
                default -> throw new IllegalArgumentException("unsupported LambdaMetafactory handle kind: " + tag);
            };
            method.instructions.add(new MethodInsnNode(opcode, handle.getOwner(), handle.getName(),
                    handle.getDesc(), handle.isInterface()));
        }

        Type implementationReturn = isConstructor ? Type.getObjectType(handle.getOwner())
                : methodType.getReturnType();
        Type instantiatedReturn = instantiatedType.getReturnType();
        Type samReturn = samType.getReturnType();
        emitAdapt(method.instructions, implementationReturn, instantiatedReturn);
        emitAdapt(method.instructions, instantiatedReturn, samReturn);
        method.instructions.add(new InsnNode(samReturn.getOpcode(Opcodes.IRETURN)));
        method.maxLocals = local;
    }

    private static void emitAdapt(InsnList instructions, Type source, Type target) {
        if (source.equals(target)) {
            return;
        }
        if (target.getSort() == Type.VOID) {
            if (source.getSort() != Type.VOID) {
                instructions.add(new InsnNode(source.getSize() == 2 ? Opcodes.POP2 : Opcodes.POP));
            }
            return;
        }
        if (source.getSort() == Type.VOID) {
            throw new IllegalArgumentException("cannot adapt void lambda value to " + target);
        }
        boolean sourcePrimitive = source.getSort() >= Type.BOOLEAN && source.getSort() <= Type.DOUBLE;
        boolean targetPrimitive = target.getSort() >= Type.BOOLEAN && target.getSort() <= Type.DOUBLE;
        if (sourcePrimitive && targetPrimitive) {
            int conversion = primitiveConversion(source, target);
            if (conversion >= 0) {
                instructions.add(new InsnNode(conversion));
            }
            return;
        }
        if (sourcePrimitive) {
            String wrapper = wrapper(source);
            instructions.add(new MethodInsnNode(Opcodes.INVOKESTATIC, wrapper, "valueOf",
                    "(" + source.getDescriptor() + ")L" + wrapper + ";", false));
            if (!target.equals(Type.getType(Object.class))) {
                instructions.add(new TypeInsnNode(Opcodes.CHECKCAST, target.getInternalName()));
            }
            return;
        }
        if (targetPrimitive) {
            String wrapper = wrapper(target);
            instructions.add(new TypeInsnNode(Opcodes.CHECKCAST, wrapper));
            String method = switch (target.getSort()) {
                case Type.BOOLEAN -> "booleanValue";
                case Type.BYTE -> "byteValue";
                case Type.CHAR -> "charValue";
                case Type.SHORT -> "shortValue";
                case Type.INT -> "intValue";
                case Type.FLOAT -> "floatValue";
                case Type.LONG -> "longValue";
                case Type.DOUBLE -> "doubleValue";
                default -> throw new IllegalArgumentException("unsupported primitive type: " + target);
            };
            instructions.add(new MethodInsnNode(Opcodes.INVOKEVIRTUAL, wrapper, method,
                    "()" + target.getDescriptor(), false));
            return;
        }
        if (!target.equals(Type.getType(Object.class))) {
            instructions.add(new TypeInsnNode(Opcodes.CHECKCAST, target.getInternalName()));
        }
    }

    private static int primitiveConversion(Type source, Type target) {
        if (source.getSort() == target.getSort()) {
            return -1;
        }
        if (source.getSort() <= Type.INT && target.getSort() <= Type.INT) {
            return switch (target.getSort()) {
                case Type.BYTE -> Opcodes.I2B;
                case Type.CHAR -> Opcodes.I2C;
                case Type.SHORT -> Opcodes.I2S;
                default -> -1;
            };
        }
        return switch (source.getSort()) {
            case Type.INT, Type.BYTE, Type.CHAR, Type.SHORT, Type.BOOLEAN -> switch (target.getSort()) {
                case Type.LONG -> Opcodes.I2L;
                case Type.FLOAT -> Opcodes.I2F;
                case Type.DOUBLE -> Opcodes.I2D;
                default -> throw new IllegalArgumentException("unsupported primitive conversion: " + source + " to " + target);
            };
            case Type.LONG -> switch (target.getSort()) {
                case Type.INT, Type.BYTE, Type.CHAR, Type.SHORT -> Opcodes.L2I;
                case Type.FLOAT -> Opcodes.L2F;
                case Type.DOUBLE -> Opcodes.L2D;
                default -> throw new IllegalArgumentException("unsupported primitive conversion: " + source + " to " + target);
            };
            case Type.FLOAT -> switch (target.getSort()) {
                case Type.INT, Type.BYTE, Type.CHAR, Type.SHORT -> Opcodes.F2I;
                case Type.LONG -> Opcodes.F2L;
                case Type.DOUBLE -> Opcodes.F2D;
                default -> throw new IllegalArgumentException("unsupported primitive conversion: " + source + " to " + target);
            };
            case Type.DOUBLE -> switch (target.getSort()) {
                case Type.INT, Type.BYTE, Type.CHAR, Type.SHORT -> Opcodes.D2I;
                case Type.LONG -> Opcodes.D2L;
                case Type.FLOAT -> Opcodes.D2F;
                default -> throw new IllegalArgumentException("unsupported primitive conversion: " + source + " to " + target);
            };
            default -> throw new IllegalArgumentException("unsupported primitive conversion: " + source + " to " + target);
        };
    }

    private static String wrapper(Type type) {
        return switch (type.getSort()) {
            case Type.BOOLEAN -> "java/lang/Boolean";
            case Type.BYTE -> "java/lang/Byte";
            case Type.CHAR -> "java/lang/Character";
            case Type.SHORT -> "java/lang/Short";
            case Type.INT -> "java/lang/Integer";
            case Type.FLOAT -> "java/lang/Float";
            case Type.LONG -> "java/lang/Long";
            case Type.DOUBLE -> "java/lang/Double";
            default -> throw new IllegalArgumentException("not a primitive type: " + type);
        };
    }

    private static void appendImplementationHandle(InsnList result, Handle handle, String owner) {
        appendClass(result, Type.getObjectType(handle.getOwner()));
        if (handle.getTag() != Opcodes.H_NEWINVOKESPECIAL) {
            result.add(new LdcInsnNode(handle.getName()));
        }

        switch (handle.getTag()) {
            case Opcodes.H_GETFIELD -> {
                appendFieldType(result, handle.getDesc());
                result.add(new MethodInsnNode(Opcodes.INVOKEVIRTUAL, LOOKUP, "findGetter",
                        "(Ljava/lang/Class;Ljava/lang/String;Ljava/lang/Class;)Ljava/lang/invoke/MethodHandle;",
                        false));
            }
            case Opcodes.H_GETSTATIC -> {
                appendFieldType(result, handle.getDesc());
                result.add(new MethodInsnNode(Opcodes.INVOKEVIRTUAL, LOOKUP, "findStaticGetter",
                        "(Ljava/lang/Class;Ljava/lang/String;Ljava/lang/Class;)Ljava/lang/invoke/MethodHandle;",
                        false));
            }
            case Opcodes.H_PUTFIELD -> {
                appendFieldType(result, handle.getDesc());
                result.add(new MethodInsnNode(Opcodes.INVOKEVIRTUAL, LOOKUP, "findSetter",
                        "(Ljava/lang/Class;Ljava/lang/String;Ljava/lang/Class;)Ljava/lang/invoke/MethodHandle;",
                        false));
            }
            case Opcodes.H_PUTSTATIC -> {
                appendFieldType(result, handle.getDesc());
                result.add(new MethodInsnNode(Opcodes.INVOKEVIRTUAL, LOOKUP, "findStaticSetter",
                        "(Ljava/lang/Class;Ljava/lang/String;Ljava/lang/Class;)Ljava/lang/invoke/MethodHandle;",
                        false));
            }
            case Opcodes.H_INVOKESTATIC, Opcodes.H_INVOKEVIRTUAL, Opcodes.H_INVOKEINTERFACE -> {
                appendMethodType(result, handle.getDesc(), owner);
                String lookupMethod = handle.getTag() == Opcodes.H_INVOKESTATIC ? "findStatic" : "findVirtual";
                result.add(new MethodInsnNode(Opcodes.INVOKEVIRTUAL, LOOKUP, lookupMethod,
                        "(Ljava/lang/Class;Ljava/lang/String;Ljava/lang/invoke/MethodType;)"
                                + "Ljava/lang/invoke/MethodHandle;", false));
            }
            case Opcodes.H_INVOKESPECIAL -> {
                appendMethodType(result, handle.getDesc(), owner);
                appendClass(result, Type.getObjectType(owner));
                result.add(new MethodInsnNode(Opcodes.INVOKEVIRTUAL, LOOKUP, "findSpecial",
                        "(Ljava/lang/Class;Ljava/lang/String;Ljava/lang/invoke/MethodType;Ljava/lang/Class;)"
                                + "Ljava/lang/invoke/MethodHandle;", false));
            }
            case Opcodes.H_NEWINVOKESPECIAL -> {
                appendMethodType(result, handle.getDesc(), owner);
                result.add(new MethodInsnNode(Opcodes.INVOKEVIRTUAL, LOOKUP, "findConstructor",
                        "(Ljava/lang/Class;Ljava/lang/invoke/MethodType;)Ljava/lang/invoke/MethodHandle;",
                        false));
            }
            default -> throw new IllegalArgumentException("unsupported LambdaMetafactory handle kind: "
                    + handle.getTag());
        }
    }

    private static void appendFieldType(InsnList result, String descriptor) {
        appendClass(result, Type.getType(descriptor));
    }

    private static void appendMethodType(InsnList result, String descriptor, String owner) {
        result.add(new LdcInsnNode(descriptor));
        appendClass(result, Type.getObjectType(owner));
        result.add(new MethodInsnNode(Opcodes.INVOKEVIRTUAL, "java/lang/Class", "getClassLoader",
                "()Ljava/lang/ClassLoader;", false));
        result.add(new MethodInsnNode(Opcodes.INVOKESTATIC, METHOD_TYPE,
                "fromMethodDescriptorString",
                "(Ljava/lang/String;Ljava/lang/ClassLoader;)Ljava/lang/invoke/MethodType;", false));
    }

    private static void appendClass(InsnList result, Type type) {
        result.add(new LdcInsnNode(type));
    }

    private static void box(InsnList result, Type type) {
        String owner;
        String descriptor;
        switch (type.getSort()) {
            case Type.BOOLEAN -> {
                owner = "java/lang/Boolean";
                descriptor = "Z";
            }
            case Type.CHAR -> {
                owner = "java/lang/Character";
                descriptor = "C";
            }
            case Type.BYTE -> {
                owner = "java/lang/Byte";
                descriptor = "B";
            }
            case Type.SHORT -> {
                owner = "java/lang/Short";
                descriptor = "S";
            }
            case Type.INT -> {
                owner = "java/lang/Integer";
                descriptor = "I";
            }
            case Type.FLOAT -> {
                owner = "java/lang/Float";
                descriptor = "F";
            }
            case Type.LONG -> {
                owner = "java/lang/Long";
                descriptor = "J";
            }
            case Type.DOUBLE -> {
                owner = "java/lang/Double";
                descriptor = "D";
            }
            default -> {
                return;
            }
        }
        result.add(new MethodInsnNode(Opcodes.INVOKESTATIC, owner, "valueOf",
                "(" + descriptor + ")L" + owner + ";", false));
    }

    private static void pushInt(InsnList result, int value) {
        if (value >= -1 && value <= 5) {
            result.add(new InsnNode(Opcodes.ICONST_0 + value));
        } else if (value <= Byte.MAX_VALUE) {
            result.add(new IntInsnNode(Opcodes.BIPUSH, value));
        } else if (value <= Short.MAX_VALUE) {
            result.add(new IntInsnNode(Opcodes.SIPUSH, value));
        } else {
            result.add(new LdcInsnNode(value));
        }
    }

    private static void appendRecipe(InsnList result, InvokeDynamicInsnNode dynamic,
                                     Type[] arguments, int[] locals) {
        if (dynamic.bsmArgs.length == 0 || !(dynamic.bsmArgs[0] instanceof String recipe)) {
            throw new IllegalArgumentException("StringConcatFactory recipe is missing");
        }

        int argumentIndex = 0;
        int constantIndex = 1;
        StringBuilder literal = new StringBuilder();
        for (int index = 0; index < recipe.length(); index++) {
            char value = recipe.charAt(index);
            if (value == '\u0001' || value == '\u0002') {
                appendLiteral(result, literal);
                if (value == '\u0001') {
                    if (argumentIndex >= arguments.length) {
                        throw new IllegalArgumentException("StringConcatFactory recipe uses too many arguments");
                    }
                    appendArgument(result, arguments[argumentIndex], locals[argumentIndex]);
                    argumentIndex++;
                } else {
                    if (constantIndex >= dynamic.bsmArgs.length) {
                        throw new IllegalArgumentException("StringConcatFactory recipe uses a missing constant");
                    }
                    appendConstant(result, dynamic.bsmArgs[constantIndex++]);
                }
            } else {
                literal.append(value);
            }
        }
        appendLiteral(result, literal);
        if (argumentIndex != arguments.length || constantIndex != dynamic.bsmArgs.length) {
            throw new IllegalArgumentException("StringConcatFactory recipe does not consume all inputs");
        }
    }

    private static void appendLiteral(InsnList result, StringBuilder literal) {
        if (literal.length() == 0) {
            return;
        }
        result.add(new LdcInsnNode(literal.toString()));
        appendString(result);
        literal.setLength(0);
    }

    private static void appendArgument(InsnList result, Type type, int local) {
        result.add(new VarInsnNode(type.getOpcode(Opcodes.ILOAD), local));
        String valueDescriptor;
        if (type.getSort() == Type.BYTE || type.getSort() == Type.SHORT) {
            valueDescriptor = "I";
        } else if (type.getSort() == Type.ARRAY) {
            valueDescriptor = type.getDescriptor().equals("[C") ? "[C" : "Ljava/lang/Object;";
        } else if (type.getSort() == Type.OBJECT) {
            valueDescriptor = "Ljava/lang/Object;";
        } else {
            valueDescriptor = type.getDescriptor();
        }
        result.add(new MethodInsnNode(Opcodes.INVOKESTATIC, STRING, "valueOf",
                "(" + valueDescriptor + ")Ljava/lang/String;", false));
        appendString(result);
    }

    private static void appendConstant(InsnList result, Object constant) {
        if (constant instanceof String || constant instanceof Integer || constant instanceof Long
                || constant instanceof Float || constant instanceof Double) {
            Type type = constant instanceof String ? Type.getType(String.class)
                    : constant instanceof Integer ? Type.INT_TYPE
                    : constant instanceof Long ? Type.LONG_TYPE
                    : constant instanceof Float ? Type.FLOAT_TYPE : Type.DOUBLE_TYPE;
            result.add(new LdcInsnNode(constant));
            result.add(new MethodInsnNode(Opcodes.INVOKESTATIC, STRING, "valueOf",
                    "(" + type.getDescriptor() + ")Ljava/lang/String;", false));
            appendString(result);
            return;
        }
        if (constant instanceof Type type && type.getSort() != Type.METHOD) {
            result.add(new LdcInsnNode(type));
            result.add(new MethodInsnNode(Opcodes.INVOKESTATIC, STRING, "valueOf",
                    "(Ljava/lang/Object;)Ljava/lang/String;", false));
            appendString(result);
            return;
        }
        throw new IllegalArgumentException("unsupported StringConcatFactory constant: "
                + (constant == null ? "null" : constant.getClass().getName()));
    }

    private static void appendString(InsnList result) {
        result.add(new MethodInsnNode(Opcodes.INVOKEVIRTUAL, STRING_BUILDER, "append",
                "(Ljava/lang/String;)Ljava/lang/StringBuilder;", false));
    }
}
