// The generated mappings without a game: every family variant's own field set
// detects as exactly that variant, every field has a path for each variant of
// its owner, and game.hpp compiles against the library.

#include <cstdio>
#include <vector>

#include "game.hpp"
#include "mappings.hpp"

// The shape sz_mappings_detect_variant reads from a declared field.
struct sz_test_Field {
    const char* name;
    const char* descriptor;
    bool static_field;

    [[nodiscard]] bool is_static() const {
        return static_field;
    }
};

static std::vector<sz_test_Field> sz_test_fields_of(const sz_mappings_Variant& variant) {
    std::vector<sz_test_Field> fields;
    for (int index = 0; index < variant.field_count; ++index) {
        const auto& field = variant.fields[index];
        fields.push_back({field.name, field.descriptor, field.is_static});
    }
    return fields;
}

static int sz_test_detection() {
    int failures = 0;
    for (const auto* mapped : sz_mappings_classes) {
        for (int index = 0; index < mapped->variant_count; ++index) {
            const auto& variant = mapped->variants[index];
            const auto detected = sz_mappings_detect_variant(*mapped, sz_test_fields_of(variant));
            if (detected.status != sz_mappings_DetectStatus::exact
                || detected.variant != variant.variant) {
                std::printf("FAIL %s: variant %d detects as %d\n", mapped->key, variant.variant,
                            detected.variant);
                ++failures;
            }
        }
    }
    return failures;
}

static int sz_test_paths() {
    int failures = 0;
    for (const auto* field : sz_mappings_fields) {
        const auto& owner = *field->owner;
        if (!owner.is_family) {
            if (!sz_mappings_path_for(*field, -1)) {
                std::printf("FAIL %s: no path\n", field->key);
                ++failures;
            }
            continue;
        }
        for (int index = 0; index < owner.variant_count; ++index) {
            const int variant = owner.variants[index].variant;
            if (!sz_mappings_path_for(*field, variant)) {
                std::printf("FAIL %s: no path for variant %d\n", field->key, variant);
                ++failures;
            }
        }
    }
    return failures;
}

int main() {
    const int failures = sz_test_detection() + sz_test_paths();
    std::printf("%zu classes, %zu fields, %d failures\n", std::size(sz_mappings_classes),
                std::size(sz_mappings_fields), failures);
    return failures == 0 ? 0 : 1;
}
