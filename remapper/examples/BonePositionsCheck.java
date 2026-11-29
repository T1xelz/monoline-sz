import java.lang.invoke.MethodType;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

/** Isolated fixture checks; does not load any client classes. */
public final class BonePositionsCheck {
    public static final class Vector {
        public float x;
        public float y;
        public float z;

        public Vector() {
        }

        Vector(float x, float y, float z) {
            this.x = x;
            this.y = y;
            this.z = z;
        }
    }

    public static class Entity {
    }

    public static final class Player extends Entity {
    }

    public static final class Npc extends Entity {
        public final Animation animation = new Animation();
        public final Config config = new Config();

        public boolean sneaking() {
            return true;
        }
    }

    public static final class Config {
        public int size = 10;
    }

    public static final class Mutant extends Entity {
        public Handler handler() {
            return new Handler();
        }
    }

    public static final class Handler {
        public final Context context = new Context();
    }

    public static final class Bone {
        public int index;
    }

    public static final class Skeleton {
        public Bone find(String name) {
            return name.equals("head") ? new Bone() : null;
        }
    }

    public static final class Pose {
        // A pre-rotated body pose: local (1,2,3), rotated +90 degrees around Y.
        public final Vector[] positions = {new Vector(3.0f, 2.0f, -1.0f)};
    }

    public static final class Context {
        public static boolean poseReady = true;
        public Skeleton skeleton() {
            return new Skeleton();
        }

        public Pose pose() {
            return poseReady ? new Pose() : null;
        }
    }

    public static final class Animation {
        public static final Animation lookup = new Animation();
        public static boolean ready = true;
        public static boolean modelReady = true;
        public static boolean modelPresent = true;

        public Animation player(Player entity) {
            return this;
        }

        public Animation controller() {
            return this;
        }

        public boolean ready() {
            return ready;
        }

        public Animation model() {
            return modelPresent ? this : null;
        }

        public boolean modelReady() {
            return modelReady;
        }

        public Context context() {
            return new Context();
        }

        public Pose pose() {
            return Context.poseReady ? new Pose() : null;
        }
    }

    public static class PositionSource {
        public PositionSource(Entity entity) {
        }

        public Vector position(Vector target, String name) {
            target.x = 10.0f;
            target.y = 20.0f;
            target.z = 30.0f;
            return target;
        }
    }

    public static final class MutantPositionSource extends PositionSource {
        public MutantPositionSource(Mutant entity, Vector zero, String name) {
            super(entity);
            if (zero.x != 0.0f || zero.y != 0.0f || zero.z != 0.0f || !name.equals("head")) {
                throw new AssertionError("Wrong engine attachment arguments");
            }
        }

        @Override
        public Vector position(Vector target, String name) {
            super.position(target, name);
            target.x += 6.0f;
            target.y += 4.0f;
            target.z -= 2.0f;
            return target;
        }
    }

    private final Map<String, Object> classes = new HashMap<>();
    private final Map<String, Object> methods = new HashMap<>();
    private final Map<String, Object> fields = new HashMap<>();

    private void type(String key, Class<?> type) {
        classes.put(key, Map.of("name", type.getName()));
    }

    private void method(String key, Class<?> owner, String name, Class<?>... args) throws Exception {
        Method method = owner.getDeclaredMethod(name, args);
        methods.put(key, Map.of("owner", owner.getName(), "name", name, "desc",
                MethodType.methodType(method.getReturnType(), args).descriptorString()));
    }

    private void field(String key, Class<?> owner, String name) throws Exception {
        Field field = owner.getDeclaredField(name);
        Map<String, Object> operation = Map.of("op", Modifier.isStatic(field.getModifiers()) ? "getStatic" : "getField",
                "owner", owner.getName(), "name", name, "desc", field.getType().descriptorString());
        fields.put(key, Map.of("paths", List.of(Map.of("ops", List.of(operation)))));
    }

    private BonePositions fixture() throws Exception {
        type("Entity", Entity.class);
        type("EntityPlayer", Player.class);
        type("Npc", Npc.class);
        type("NpcAnimation", Animation.class);
        type("Mutant", Mutant.class);
        type("Vector3f", Vector.class);
        type("EntityPositionSource", PositionSource.class);
        type("MutantBonePositionSource", MutantPositionSource.class);
        method("PlayerAnimationLookup.getPlayerAnimation", Animation.class, "player", Player.class);
        method("PlayerAnimation.getController", Animation.class, "controller");
        method("NpcAnimation.getController", Animation.class, "controller");
        method("CharacterAnimationController.isReady", Animation.class, "ready");
        method("PlayerAnimation.getBodyModel", Animation.class, "model");
        method("NpcAnimation.getBodyModel", Animation.class, "model");
        method("PlayerAnimation.getBodyPose", Animation.class, "pose");
        method("NpcAnimation.getBodyPose", Animation.class, "pose");
        method("BodyModel.isReady", Animation.class, "modelReady");
        method("BodyModel.getContext", Animation.class, "context");
        method("AnimationPoseSource.getSkeleton", Context.class, "skeleton");
        method("SkeletonPoseSource.getPose", Context.class, "pose");
        method("Skeleton.findBone", Skeleton.class, "find", String.class);
        method("EntityPositionSource.getPosition", PositionSource.class, "position", Vector.class, String.class);
        method("Npc.isSneaking", Npc.class, "sneaking");
        method("Mutant.getAnimationHandler", Mutant.class, "handler");
        field("CharacterAnimation.lookup", Animation.class, "lookup");
        field("Npc.animation", Npc.class, "animation");
        field("Npc.config", Npc.class, "config");
        field("NpcConfig.size", Config.class, "size");
        field("MutantAnimationHandler.context", Handler.class, "context");
        field("Bone.index", Bone.class, "index");
        field("SkeletonState.positions", Pose.class, "positions");
        field("Vector3f.x", Vector.class, "x");
        field("Vector3f.y", Vector.class, "y");
        field("Vector3f.z", Vector.class, "z");
        return new BonePositions(Map.of("classes", classes, "methods", methods, "fields", fields),
                BonePositionsCheck.class.getClassLoader());
    }

    private static void expect(BonePositions.Vec3 actual, double x, double y, double z) {
        if (Math.abs(actual.x() - x) > 1e-6 || Math.abs(actual.y() - y) > 1e-6 || Math.abs(actual.z() - z) > 1e-6) {
            throw new AssertionError("Unexpected world position: " + actual);
        }
    }

    public static void main(String[] args) throws Exception {
        BonePositions positions = new BonePositionsCheck().fixture();
        expect(positions.worldPosition(new Player(), "head").orElseThrow(), 13.0, 22.0, 29.0);
        expect(positions.worldPosition(new Npc(), "head").orElseThrow(), 16.0, 23.875, 28.0);
        expect(positions.worldPosition(new Mutant(), "head").orElseThrow(), 16.0, 24.0, 28.0);
        if (positions.worldPosition(new Player(), "missing").isPresent()
                || positions.worldPosition(new Entity(), "head").isPresent()) {
            throw new AssertionError("Missing bone/unsupported entity should return empty");
        }
        Animation.ready = false;
        if (positions.worldPosition(new Player(), "head").isPresent()) {
            throw new AssertionError("Unready animation should return empty");
        }
        Animation.ready = true;
        Animation.modelReady = false;
        if (positions.worldPosition(new Npc(), "head").isPresent()) {
            throw new AssertionError("Unready body model should return empty");
        }
        Animation.modelReady = true;
        Animation.modelPresent = false;
        if (positions.worldPosition(new Player(), "head").isPresent()) {
            throw new AssertionError("Missing body model should return empty");
        }
        Animation.modelPresent = true;
        Context.poseReady = false;
        if (positions.worldPosition(new Mutant(), "head").isPresent()) {
            throw new AssertionError("Missing mutant pose must not return the entity origin");
        }
        Context.poseReady = true;
        BonePositionsCheck wrongDescriptor = new BonePositionsCheck();
        BonePositions invalid = wrongDescriptor.fixture();
        wrongDescriptor.methods.put("PlayerAnimation.getController", Map.of("owner", Animation.class.getName(),
                "name", "controller", "desc", "()Ljava/lang/Object;"));
        try {
            invalid.worldPosition(new Player(), "head");
            throw new AssertionError("A wrong return descriptor must not select a same-name method");
        } catch (NoSuchMethodException expected) {
            // Return type is part of a JVM descriptor even though Java source cannot overload it alone.
        }
        if (args.length == 1) {
            BonePositions.load(Path.of(args[0]), BonePositionsCheck.class.getClassLoader());
        }
        System.out.println("BonePositions: player, NPC scale/sneak, mutant engine dispatch, missing/unready checks passed");
    }
}
