#pragma once

// Reads and writes the game's classes through the remapper's data
// (mappings.hpp, types in sz/mappings_types.hpp), picking each family's loaded
// variant at run time. The generated wrappers in game.hpp sit on top of this.

#include <cstdint>
#include <mutex>
#include <optional>
#include <span>
#include <string>
#include <unordered_map>

#include "sz/jvm_attach.hpp"
#include "sz/jvm_bridge.hpp"
#include "sz/mappings_types.hpp"

class sz_jvm_Mapped {
public:
    // `stub` and `thread` are needed only to write and call; `thread` must be
    // this thread, attached with sz_jvm_attach_current_thread.
    explicit sz_jvm_Mapped(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub* stub = nullptr,
                           std::uintptr_t thread = 0);

    [[nodiscard]] const sz_jvm_Runtime& runtime() const noexcept;
    [[nodiscard]] const sz_jvm_CallStub* stub() const noexcept;

    // The loaded variant of a family (-1 for ordinary classes), cached.
    // Accepts an exact match or a single matching fallback rule; throws otherwise.
    [[nodiscard]] int variant(const sz_mappings_Class& mapped_class) const;

    // Applies the field's ops for its owner's variant. `object` is ignored for
    // static fields. Returns the last value as read_field does.
    [[nodiscard]] sz_jvm_Value read(const sz_mappings_Field& field,
                                    sz_jvm_ObjectRef object = {}) const;

    // Stores `value` where read() would read it: the earlier ops find the
    // holder, the last one names the field. Encoded fields get the inverse of
    // their codec (sz_jvm_encode).
    void write(const sz_mappings_Field& field, sz_jvm_ObjectRef object,
               const sz_jvm_Value& value) const;

    // A derived value (Entity.x and the like) of `object`.
    [[nodiscard]] sz_jvm_Value derived(const sz_mappings_Derived& derived,
                                       sz_jvm_ObjectRef object) const;

    // Calls a mapped method; virtual on `receiver` unless static.
    sz_jvm_Value call(const sz_mappings_Method& method, sz_jvm_ObjectRef receiver,
                      std::span<const sz_jvm_Value> arguments = {}) const;

private:
    const sz_mappings_FieldPath& path_of(const sz_mappings_Field& field,
                                         sz_jvm_ObjectRef object) const;
    sz_jvm_Value step(const sz_mappings_Field& field, const sz_mappings_Op& op,
                      const sz_jvm_Value& current) const;
    const sz_mappings_Decoder& decoder_for(const sz_mappings_Field& field, const sz_mappings_Op& op,
                                           sz_jvm_ObjectRef self) const;
    sz_jvm_Value decode(const sz_mappings_Field& field, const sz_mappings_Op& op,
                        sz_jvm_ObjectRef self, const sz_jvm_Value& stored) const;
    sz_jvm_Value encode(const sz_mappings_Field& field, const sz_mappings_Op& op,
                        sz_jvm_ObjectRef self, const sz_jvm_Value& value) const;
    void require_calls() const;

    const sz_jvm_Runtime& runtime_;
    const sz_jvm_CallStub* stub_;
    std::uintptr_t thread_;
    mutable std::unordered_map<const sz_mappings_Class*, int> variants_;
    mutable std::recursive_mutex mutex_;
};

// Base of the generated wrappers: a mapped object of one game class.
struct sz_jvm_MappedObject {
    const sz_jvm_Mapped* mapped{};
    sz_jvm_ObjectRef ref{};

    sz_jvm_MappedObject() = default;
    sz_jvm_MappedObject(const sz_jvm_Mapped* mapped_by, sz_jvm_ObjectRef object);

    // The object a global handle holds now.
    sz_jvm_MappedObject(const sz_jvm_Mapped* mapped_by, const sz_jvm_Global& handle);

    explicit operator bool() const noexcept;

    // The same object seen as another mapped class (a superclass, say).
    template <class T>
    [[nodiscard]] T as() const {
        return T{mapped, ref};
    }

    // A handle that keeps this object across GCs; read it back as T{mapped, handle}.
    [[nodiscard]] sz_jvm_Global keep(const sz_jvm_JavaVm& vm) const;
};

// Conversions the wrappers use. Both accept null (monostate) and throw on other types.
[[nodiscard]] sz_jvm_ObjectRef sz_jvm_object_of(const sz_jvm_Value& value);
[[nodiscard]] std::optional<std::string> sz_jvm_string_of(const sz_jvm_Value& value);
