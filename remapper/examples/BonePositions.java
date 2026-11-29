import java.io.IOException;
import java.lang.invoke.MethodType;
import java.lang.reflect.Array;
import java.lang.reflect.Constructor;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;

/** Run inside the client JVM, on its render thread after the entity animation update. */
public final class BonePositions {
    public record Vec3(double x, double y, double z) {
        Vec3 add(Vec3 other) {
            return new Vec3(x + other.x, y + other.y, z + other.z);
        }

        Vec3 scale(double factor) {
            return new Vec3(x * factor, y * factor, z * factor);
        }

    }

    private final Map<String, Object> mappings;
    private final ClassLoader loader;
    private final Map<String, Class<?>> classes = new HashMap<>();
    private final Map<String, Method> methods = new HashMap<>();

    public BonePositions(Map<String, Object> mappings, ClassLoader loader) {
        this.mappings = Map.copyOf(mappings);
        this.loader = loader;
    }

    public static BonePositions load(Path mappingFile, ClassLoader gameLoader) throws IOException {
        Map<String, Object> root = object(new Json(Files.readString(mappingFile)).parse());
        if (!(root.get("schema") instanceof Number schema) || schema.intValue() != 3) {
            throw new IllegalArgumentException("Expected mappings schema 3");
        }
        BonePositions result = new BonePositions(root, gameLoader);
        for (String alias : List.of("Entity", "EntityPlayer", "Npc", "NpcAnimation", "Mutant", "Vector3f",
                "EntityPositionSource", "MutantBonePositionSource")) {
            result.entry("classes", alias);
        }
        for (String alias : List.of("PlayerAnimationLookup.getPlayerAnimation", "PlayerAnimation.getController",
                "NpcAnimation.getController", "CharacterAnimationController.isReady", "PlayerAnimation.getBodyModel",
                "NpcAnimation.getBodyModel", "PlayerAnimation.getBodyPose", "NpcAnimation.getBodyPose", "BodyModel.isReady", "BodyModel.getContext",
                "AnimationPoseSource.getSkeleton", "SkeletonPoseSource.getPose", "Skeleton.findBone",
                "EntityPositionSource.getPosition", "Npc.isSneaking", "Mutant.getAnimationHandler")) {
            result.entry("methods", alias);
        }
        for (String alias : List.of("CharacterAnimation.lookup", "Npc.animation", "Npc.config", "NpcConfig.size",
                "MutantAnimationHandler.context", "Bone.index", "SkeletonState.positions",
                "Vector3f.x", "Vector3f.y", "Vector3f.z")) {
            result.entry("fields", alias);
        }
        return result;
    }

    /** Empty means the model/pose/bone is unavailable; reflection/mapping errors are never hidden. */
    public Optional<Vec3> worldPosition(Object entity, String boneName) throws ReflectiveOperationException {
        if (entity == null || boneName == null || boneName.isBlank()) {
            throw new IllegalArgumentException("entity and boneName are required");
        }
        Object context;
        Object pose;
        double scale = 1.0;
        double verticalOffset = 0.0;
        if (type("EntityPlayer").isInstance(entity)) {
            Object lookup = field("CharacterAnimation.lookup", null);
            Object animation = call("PlayerAnimationLookup.getPlayerAnimation", lookup, entity);
            if (animation == null) {
                return Optional.empty();
            }
            Object controller = call("PlayerAnimation.getController", animation);
            if (!Boolean.TRUE.equals(call("CharacterAnimationController.isReady", controller))) {
                return Optional.empty();
            }
            Object model = call("PlayerAnimation.getBodyModel", animation);
            if (model == null || !Boolean.TRUE.equals(call("BodyModel.isReady", model))) {
                return Optional.empty();
            }
            context = call("BodyModel.getContext", model);
            pose = call("PlayerAnimation.getBodyPose", animation);
        } else if (type("Npc").isInstance(entity)) {
            Object animation = field("Npc.animation", entity);
            if (!type("NpcAnimation").isInstance(animation)) {
                return Optional.empty();
            }
            Object controller = call("NpcAnimation.getController", animation);
            if (!Boolean.TRUE.equals(call("CharacterAnimationController.isReady", controller))) {
                return Optional.empty();
            }
            Object model = call("NpcAnimation.getBodyModel", animation);
            if (model == null || !Boolean.TRUE.equals(call("BodyModel.isReady", model))) {
                return Optional.empty();
            }
            context = call("BodyModel.getContext", model);
            pose = call("NpcAnimation.getBodyPose", animation);
            scale = number(field("NpcConfig.size", field("Npc.config", entity))) / 5.0;
            verticalOffset = Boolean.TRUE.equals(call("Npc.isSneaking", entity)) ? -0.125 : 0.0;
        } else if (type("Mutant").isInstance(entity)) {
            return mutantPosition(entity, boneName);
        } else {
            return Optional.empty();
        }
        if (context == null) {
            return Optional.empty();
        }
        Object skeleton = call("AnimationPoseSource.getSkeleton", context);
        if (skeleton == null || pose == null) {
            return Optional.empty();
        }
        Object bone = call("Skeleton.findBone", skeleton, boneName);
        if (bone == null) {
            return Optional.empty();
        }
        int index = ((Number) field("Bone.index", bone)).intValue();
        Object positions = field("SkeletonState.positions", pose);
        if (index < 0 || index >= Array.getLength(positions)) {
            throw new IllegalStateException("Bone index does not belong to the current pose: " + index);
        }
        Vec3 offset = vector(Array.get(positions, index)).scale(scale).add(new Vec3(0.0, verticalOffset, 0.0));
        Object source = type("EntityPositionSource").getConstructor(type("Entity")).newInstance(entity);
        Object origin = call("EntityPositionSource.getPosition", source,
                type("Vector3f").getConstructor().newInstance(), null);
        return Optional.of(vector(origin).add(offset));
    }

    private Optional<Vec3> mutantPosition(Object entity, String boneName) throws ReflectiveOperationException {
        Object handler = call("Mutant.getAnimationHandler", entity);
        Object context = field("MutantAnimationHandler.context", handler);
        Object skeleton = call("AnimationPoseSource.getSkeleton", context);
        if (skeleton == null || call("Skeleton.findBone", skeleton, boneName) == null
                || call("SkeletonPoseSource.getPose", context) == null) {
            return Optional.empty();
        }
        Object zero = type("Vector3f").getConstructor().newInstance();
        Constructor<?> selected = null;
        for (Constructor<?> candidate : type("MutantBonePositionSource").getConstructors()) {
            Class<?>[] parameters = candidate.getParameterTypes();
            if (parameters.length == 3 && parameters[0].isInstance(entity)
                    && parameters[1].isInstance(zero) && parameters[2] == String.class) {
                if (selected != null) {
                    throw new NoSuchMethodException("Ambiguous mutant bone position constructor");
                }
                selected = candidate;
            }
        }
        if (selected == null) {
            throw new NoSuchMethodException("MutantBonePositionSource(Mutant, Vector3fView, String)");
        }
        Object source = selected.newInstance(entity, zero, boneName);
        return Optional.of(vector(call("EntityPositionSource.getPosition", source,
                type("Vector3f").getConstructor().newInstance(), boneName)));
    }

    private Vec3 vector(Object value) throws ReflectiveOperationException {
        return new Vec3(number(field("Vector3f.x", value)), number(field("Vector3f.y", value)),
                number(field("Vector3f.z", value)));
    }

    private static double number(Object value) {
        double result = ((Number) value).doubleValue();
        if (!Double.isFinite(result)) {
            throw new IllegalStateException("Non-finite animation coordinate");
        }
        return result;
    }

    private Class<?> type(String alias) throws ClassNotFoundException {
        Class<?> cached = classes.get(alias);
        if (cached == null) {
            cached = Class.forName(((String) entry("classes", alias).get("name")).replace('/', '.'), false, loader);
            classes.put(alias, cached);
        }
        return cached;
    }

    private Object call(String alias, Object receiver, Object... arguments) throws ReflectiveOperationException {
        Method method = methods.get(alias);
        if (method == null) {
            Map<String, Object> mapping = entry("methods", alias);
            MethodType signature = MethodType.fromMethodDescriptorString((String) mapping.get("desc"), loader);
            Class<?> owner = Class.forName(((String) mapping.get("owner")).replace('/', '.'), false, loader);
            for (Method candidate : owner.getDeclaredMethods()) {
                if (candidate.getName().equals(mapping.get("name"))
                        && MethodType.methodType(candidate.getReturnType(), candidate.getParameterTypes()).equals(signature)) {
                    method = candidate;
                    break;
                }
            }
            if (method == null) {
                throw new NoSuchMethodException(alias + " " + mapping);
            }
            method.setAccessible(true);
            methods.put(alias, method);
        }
        return method.invoke(receiver, arguments);
    }

    private Object field(String alias, Object receiver) throws ReflectiveOperationException {
        List<?> paths = (List<?>) entry("fields", alias).get("paths");
        if (paths == null || paths.isEmpty()) {
            throw new IllegalArgumentException("No field access path: " + alias);
        }
        List<?> operations = (List<?>) object(paths.get(0)).get("ops");
        for (Object path : paths) {
            if (!operations.equals(object(path).get("ops"))) {
                throw new IllegalArgumentException("Variant-specific field needs a variant resolver: " + alias);
            }
        }
        Object value = receiver;
        for (Object operation : operations) {
            Map<String, Object> op = object(operation);
            String kind = (String) op.get("op");
            if (!kind.equals("getField") && !kind.equals("getStatic")) {
                throw new IllegalArgumentException("Unsupported field operation: " + kind);
            }
            Class<?> owner = Class.forName(((String) op.get("owner")).replace('/', '.'), false, loader);
            Field field = null;
            for (Field candidate : owner.getDeclaredFields()) {
                if (candidate.getName().equals(op.get("name"))
                        && candidate.getType().descriptorString().equals(op.get("desc"))) {
                    field = candidate;
                    break;
                }
            }
            if (field == null) {
                throw new NoSuchFieldException(alias + ": name/descriptor mismatch");
            }
            field.setAccessible(true);
            value = field.get(kind.equals("getStatic") ? null : value);
        }
        return value;
    }

    private Map<String, Object> entry(String section, String alias) {
        Object value = object(mappings.get(section)).get(alias);
        if (value == null) {
            throw new IllegalArgumentException("Missing mapping: " + section + "." + alias);
        }
        return object(value);
    }

    @SuppressWarnings("unchecked")
    private static Map<String, Object> object(Object value) {
        if (!(value instanceof Map<?, ?>)) {
            throw new IllegalArgumentException("Expected JSON object");
        }
        return (Map<String, Object>) value;
    }

    // The generated mappings contain ordinary JSON; no client/third-party JSON dependency is needed.
    private static final class Json {
        private final String text;
        private int at;

        Json(String text) {
            this.text = text;
        }

        Object parse() {
            Object result = value();
            whitespace();
            if (at != text.length()) {
                throw error();
            }
            return result;
        }

        private Object value() {
            whitespace();
            if (at >= text.length()) {
                throw error();
            }
            char next = text.charAt(at);
            if (next == '"') {
                return string();
            }
            if (next == '{') {
                at++;
                Map<String, Object> map = new HashMap<>();
                if (take('}')) {
                    return map;
                }
                do {
                    whitespace();
                    String key = string();
                    require(':');
                    if (map.containsKey(key)) {
                        throw error();
                    }
                    map.put(key, value());
                } while (take(','));
                require('}');
                return map;
            }
            if (next == '[') {
                at++;
                ArrayList<Object> values = new ArrayList<>();
                if (take(']')) {
                    return values;
                }
                do {
                    values.add(value());
                } while (take(','));
                require(']');
                return values;
            }
            for (String literal : List.of("true", "false", "null")) {
                if (text.startsWith(literal, at)) {
                    at += literal.length();
                    return literal.equals("null") ? null : Boolean.valueOf(literal);
                }
            }
            int start = at;
            while (at < text.length() && "-+0123456789.eE".indexOf(text.charAt(at)) >= 0) {
                at++;
            }
            String token = text.substring(start, at);
            if (!token.matches("-?(0|[1-9][0-9]*)(\\.[0-9]+)?([eE][+-]?[0-9]+)?")) {
                throw error();
            }
            if (token.contains(".") || token.contains("e") || token.contains("E")) {
                return Double.valueOf(token);
            }
            return Long.valueOf(token);
        }

        private String string() {
            require('"');
            StringBuilder result = new StringBuilder();
            while (at < text.length()) {
                char ch = text.charAt(at++);
                if (ch == '"') {
                    return result.toString();
                }
                if (ch < 0x20) {
                    throw error();
                }
                if (ch == '\\') {
                    if (at == text.length()) {
                        throw error();
                    }
                    ch = text.charAt(at++);
                    switch (ch) {
                        case '"', '\\', '/' -> result.append(ch);
                        case 'b' -> result.append('\b');
                        case 'f' -> result.append('\f');
                        case 'n' -> result.append('\n');
                        case 'r' -> result.append('\r');
                        case 't' -> result.append('\t');
                        case 'u' -> {
                            if (at + 4 > text.length()) {
                                throw error();
                            }
                            result.append((char) Integer.parseInt(text.substring(at, at + 4), 16));
                            at += 4;
                        }
                        default -> throw error();
                    }
                } else {
                    result.append(ch);
                }
            }
            throw error();
        }

        private void whitespace() {
            while (at < text.length() && " \r\n\t".indexOf(text.charAt(at)) >= 0) {
                at++;
            }
        }

        private boolean take(char ch) {
            whitespace();
            if (at < text.length() && text.charAt(at) == ch) {
                at++;
                return true;
            }
            return false;
        }

        private void require(char ch) {
            if (!take(ch)) {
                throw error();
            }
        }

        private IllegalArgumentException error() {
            return new IllegalArgumentException("Invalid mappings JSON at character " + at);
        }
    }
}
