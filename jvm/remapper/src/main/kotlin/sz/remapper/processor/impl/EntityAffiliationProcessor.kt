package sz.remapper.processor.impl

import org.objectweb.asm.Opcodes.GETFIELD
import org.objectweb.asm.Opcodes.PUTFIELD
import org.objectweb.asm.Type
import org.objectweb.asm.tree.FieldInsnNode
import org.objectweb.asm.tree.LdcInsnNode
import org.objectweb.asm.tree.MethodInsnNode
import org.objectweb.asm.tree.MethodNode
import sz.remapper.asm.isStatic
import sz.remapper.asm.realInsns
import sz.remapper.asm.strings
import sz.remapper.model.FieldPath
import sz.remapper.processor.MappingContext
import sz.remapper.processor.Processor

/** Player party/alliance membership and the synchronized NPC faction identity. */
class EntityAffiliationProcessor : Processor() {
    override val requires = setOf("EntityPlayer", "Npc", "DataEntry", "DataEntry.get")
    override val produces = setOf(
        "PlayerPartyComponent", "PlayerPartyComponent.get", "PlayerPartyComponent.idEntry",
        "PlayerPartyComponent.isSameParty", "PlayerPartyComponent.areSamePartyIds",
        "PlayerAllianceComponent", "PlayerAllianceComponent.get", "PlayerAllianceComponent.getId",
        "PlayerAllianceComponent.getAlliance", "PlayerAllianceComponent.hasSameAlliance",
        "Alliance", "Alliance.id", "Alliance.name", "Alliance.getId", "Alliance.getDisplayName",
        "Alliance.getRelation", "Alliance.getRelationToPlayer", "AllianceRelation", "AllianceRelation.betweenPlayers",
        "NpcFactionDefinition", "NpcFactionDefinition.id", "NpcFactionDefinition.parentAllianceId",
        "Npc.getFactionInfo", "Npc.factionInfo", "NpcFactionInfo", "NpcFactionInfo.id",
        "NpcFactionInfo.slot", "NpcFactionInfo.displayName", "NpcFactionInfo.isFriendlyTo",
        "NpcFactionInfo.getLocalDisposition", "NpcFactionDisposition",
    )

    override fun run(ctx: MappingContext) {
        val player = ctx.className("EntityPlayer")
        val party = ctx.unique("party component with player pair comparison", ctx.classesWithString("party").filter { name ->
            ctx.pool.any(name)!!.node.methods.any { it.isStatic() && it.desc == "(L$player;L$player;)Z" }
        })
        ctx.putClass("PlayerPartyComponent", party, "party component lookup and pairwise player comparison")
        method(ctx, "PlayerPartyComponent.get", "PlayerPartyComponent", "(L$player;)L$party;", true)
        method(ctx, "PlayerPartyComponent.isSameParty", "PlayerPartyComponent", "(L$player;L$player;)Z", true)
        val partyIds = method(ctx, "PlayerPartyComponent.areSamePartyIds", "PlayerPartyComponent",
            "(Ljava/lang/Long;Ljava/lang/Long;)Z", true)
        ctx.check(-1L in partyIds.realInsns().filterIsInstance<LdcInsnNode>().map { it.cst } &&
            partyIds.realInsns().filterIsInstance<MethodInsnNode>().any {
                it.owner == "java/lang/Long" && it.name == "equals" && it.desc == "(Ljava/lang/Object;)Z"
            }) { "party ID equality no longer rejects the -1 sentinel and compares boxed IDs" }
        val pair = ctx.method("PlayerPartyComponent.isSameParty")
        val pairMethod = ctx.pool.any(party)!!.node.methods.single { it.name == pair.name && it.desc == pair.desc }
        val partyRead = ctx.unique("party ID entry read by player comparison", pairMethod.realInsns()
            .filterIsInstance<FieldInsnNode>().filter { it.opcode == GETFIELD && it.owner == party && it.desc == "L${ctx.className("DataEntry")};" }
            .map { it.name })
        direct(ctx, "PlayerPartyComponent.idEntry", "PlayerPartyComponent", partyRead, "L${ctx.className("DataEntry")};",
            "DataEntry<Long> read by isSameParty; DataEntry.get returns -1 for no party")

        val component = ctx.unique("alliance_handler component", ctx.classesWithString("alliance_handler").filter { name ->
            ctx.pool.any(name)!!.node.methods.any { it.isStatic() && it.desc == "(L$player;)L$name;" }
        })
        ctx.putClass("PlayerAllianceComponent", component, "alliance_handler component with EntityPlayer lookup")
        method(ctx, "PlayerAllianceComponent.get", "PlayerAllianceComponent", "(L$player;)L$component;", true)
        val id = ctx.unique("alliance ID with stalkers fallback", ctx.pool.any(component)!!.node.methods.filter {
            !it.isStatic() && it.desc == "()Ljava/lang/String;" && "stalkers" in it.strings()
        })
        ctx.putMethod("PlayerAllianceComponent.getId", "PlayerAllianceComponent", id.name, id.desc,
            "alliance ID DataEntry read, defaulting to stalkers")
        val allianceGetter = ctx.unique("alliance definition getter using the current ID", ctx.pool.any(component)!!.node.methods.filter { m ->
            !m.isStatic() && Type.getReturnType(m.desc).sort == Type.OBJECT && Type.getArgumentTypes(m.desc).isEmpty() &&
                m.realInsns().filterIsInstance<MethodInsnNode>().any { it.owner == component && it.name == id.name && it.desc == id.desc }
        })
        val alliance = Type.getReturnType(allianceGetter.desc).internalName
        ctx.putClass("Alliance", alliance, "alliance definition returned using PlayerAllianceComponent.getId")
        ctx.putMethod("PlayerAllianceComponent.getAlliance", "PlayerAllianceComponent", allianceGetter.name, allianceGetter.desc,
            "resolves the player's current alliance definition")
        method(ctx, "PlayerAllianceComponent.hasSameAlliance", "PlayerAllianceComponent", "(L$player;L$player;)Z", true)
        val allianceIdUse = ctx.unique("alliance ID getter consumed by component comparison", ctx.pool.any(component)!!.node.methods
            .filter { it.desc == "(L$alliance;)Z" }.flatMap { it.realInsns().filterIsInstance<MethodInsnNode>() }
            .filter { it.owner == alliance && it.desc == "()Ljava/lang/String;" })
        ctx.putMethod("Alliance.getId", "Alliance", allianceIdUse.name, allianceIdUse.desc, "alliance ID compared by player component")
        ctx.putFieldFromAccessors("Alliance.id", "Alliance.getId", null, "ID returned by Alliance.getId")
        val allianceJson = ctx.unique("alliance JSON definition loader", ctx.pool.any(alliance)!!.node.methods.filter {
            "player_default_costume" in it.strings() && "questJoinMessage" in it.strings()
        })
        val nameWrite = ctx.unique("alliance name assigned after JSON name key", fieldsAfterKey(allianceJson, "name", alliance, PUTFIELD))
        direct(ctx, "Alliance.name", "Alliance", nameWrite.name, nameWrite.desc, "raw name string from alliance JSON")
        val display = ctx.unique("translated alliance display name", ctx.pool.any(alliance)!!.node.methods.filter {
            "stalker.alliance.name." in it.strings()
        })
        ctx.putMethod("Alliance.getDisplayName", "Alliance", display.name, display.desc, "localized alliance name")
        val relation = ctx.unique("alliance relation enum", ctx.pool.any(alliance)!!.node.methods.filter { m ->
            !m.isStatic() && Type.getArgumentTypes(m.desc).map { it.descriptor } == listOf("L$alliance;") &&
                Type.getReturnType(m.desc).sort == Type.OBJECT
        })
        val relationType = Type.getReturnType(relation.desc).internalName
        ctx.check(ctx.pool.any(relationType)!!.node.fields.map { it.name }.containsAll(listOf("FRIENDLY", "HOSTILE"))) {
            "alliance relation lacks FRIENDLY/HOSTILE constants"
        }
        ctx.putClass("AllianceRelation", relationType, "relation result with FRIENDLY and HOSTILE constants")
        ctx.putMethod("Alliance.getRelation", "Alliance", relation.name, relation.desc, "relation to another alliance; same ID is FRIENDLY")
        method(ctx, "Alliance.getRelationToPlayer", "Alliance", "(L$player;)L$relationType;", false)
        method(ctx, "AllianceRelation.betweenPlayers", "AllianceRelation", "(L$player;L$player;)L$relationType;", true)

        val definition = ctx.unique("NPC faction definition", ctx.classesWithString("parentAllianceId") intersect
            ctx.classesWithString("AttackFactions") intersect ctx.classesWithString("DefaultPoints"))
        ctx.putClass("NpcFactionDefinition", definition, "parentAllianceId, AttackFactions and DefaultPoints save keys")
        val serializer = ctx.unique("NPC faction serializer", ctx.pool.any(definition)!!.node.methods.filter {
            "AttackFactions" in it.strings() && "DisplayName" in it.strings() && Type.getReturnType(it.desc).sort == Type.OBJECT
        })
        for ((key, nbtKey) in listOf("id" to "Id", "parentAllianceId" to "parentAllianceId")) {
            val read = ctx.unique("NPC faction $key serialized field", fieldsAfterKey(serializer, nbtKey, definition, GETFIELD))
            direct(ctx, "NpcFactionDefinition.$key", "NpcFactionDefinition", read.name, read.desc, "saved under $nbtKey")
        }
        val npc = ctx.className("Npc")
        val copy = ctx.unique("NPC faction info copied from definition", ctx.pool.any(npc)!!.node.methods.filter {
            !it.isStatic() && Type.getArgumentTypes(it.desc).map { it.descriptor } == listOf("L$definition;") &&
                Type.getReturnType(it.desc).sort == Type.OBJECT
        })
        val info = Type.getReturnType(copy.desc).internalName
        ctx.putClass("NpcFactionInfo", info, "network faction identity and relation state copied from NpcFactionDefinition")
        method(ctx, "Npc.getFactionInfo", "Npc", "()L$info;", false)
        ctx.putFieldFromAccessors("Npc.factionInfo", "Npc.getFactionInfo", null, "client synchronized NPC faction information")
        val copied = copy.realInsns().filterIsInstance<FieldInsnNode>().filter { it.opcode == PUTFIELD && it.owner == info }
        val infoId = ctx.unique("NPC faction info ID string", copied.filter { it.desc == "Ljava/lang/String;" }.map { it.name })
        val infoSlot = ctx.unique("NPC faction info legacy slot", copied.filter { it.desc == "I" }.map { it.name })
        val definitionDisplay = ctx.unique("NPC faction DisplayName field",
            fieldsAfterKey(serializer, "DisplayName", definition, GETFIELD))
        val infoDisplay = ctx.unique("NPC faction info display text", copied.filter { it.desc == definitionDisplay.desc })
        direct(ctx, "NpcFactionInfo.id", "NpcFactionInfo", infoId, "Ljava/lang/String;", "copied from faction definition Id")
        direct(ctx, "NpcFactionInfo.slot", "NpcFactionInfo", infoSlot, "I", "legacy numeric faction slot, -1 means absent")
        direct(ctx, "NpcFactionInfo.displayName", "NpcFactionInfo", infoDisplay.name, infoDisplay.desc, "copied faction DisplayName text component")
        val friendly = method(ctx, "NpcFactionInfo.isFriendlyTo", "NpcFactionInfo", "(L$player;)Z", false)
        ctx.check(friendly.realInsns().filterIsInstance<FieldInsnNode>().any { it.name == "FRIENDLY" }) {
            "NPC faction player predicate no longer compares the FRIENDLY relation"
        }
        val disposition = ctx.unique("NPC faction local disposition", ctx.pool.any(info)!!.node.methods.filter { m ->
            !m.isStatic() && Type.getArgumentTypes(m.desc).isEmpty() && Type.getReturnType(m.desc).let { t ->
                t.sort == Type.OBJECT && ctx.pool.any(t.internalName)?.node?.fields?.map { it.name }
                    ?.containsAll(listOf("FRIENDLY", "AGGRESSIVE", "DEFAULT")) == true
            }
        })
        ctx.putClass("NpcFactionDisposition", Type.getReturnType(disposition.desc).internalName,
            "NPC faction reputation disposition, distinct from player alliance relation")
        ctx.putMethod("NpcFactionInfo.getLocalDisposition", "NpcFactionInfo", disposition.name, disposition.desc,
            "client-local faction disposition including reputation/override data")
    }

    private fun method(ctx: MappingContext, key: String, owner: String, desc: String, static: Boolean): MethodNode {
        val candidate = ctx.unique(key, ctx.pool.any(ctx.className(owner))!!.node.methods.filter { it.desc == desc && it.isStatic() == static })
        ctx.putMethod(key, owner, candidate.name, candidate.desc, "unique verified affiliation method with descriptor $desc")
        return candidate
    }

    private fun direct(ctx: MappingContext, key: String, ownerKey: String, name: String, desc: String, evidence: String) {
        val paths = ctx.pool.bodies(ctx.className(ownerKey)).associate { body ->
            ctx.check(body.node.fields.any { it.name == name && it.desc == desc && !it.isStatic() }) { "$key missing in $body" }
            body.variant to FieldPath.Direct(body.name, name, desc, false)
        }
        ctx.putField(key, ownerKey, desc, false, paths, evidence)
    }

    internal fun fieldsAfterKey(method: MethodNode, key: String, owner: String, opcode: Int): List<FieldInsnNode> {
        val insns = method.realInsns()
        return insns.indices.filter { (insns[it] as? LdcInsnNode)?.cst == key }.mapNotNull { at ->
            insns.drop(at + 1).takeWhile { it !is LdcInsnNode || it.cst !is String }
                .filterIsInstance<FieldInsnNode>().firstOrNull { it.owner == owner && it.opcode == opcode }
        }
    }
}
