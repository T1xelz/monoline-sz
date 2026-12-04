// sz_jvm_Runtime: arrays, collections, maps and object graphs.

#include <Windows.h>

#include <algorithm>
#include <cstring>
#include <functional>
#include <initializer_list>
#include <limits>
#include <mutex>
#include <span>
#include <stdexcept>
#include <string_view>
#include <type_traits>
#include <unordered_set>
#include <variant>

#include "emulator.hpp"
#include "heap.hpp"
#include "sz/jvm_bridge.hpp"
#include "sz/jvm_layout.hpp"
#include "sz/jvm_metadata.hpp"

std::vector<sz_jvm_Value> sz_jvm_Runtime::read_array(sz_jvm_ObjectRef array) const {
    const std::lock_guard lock(mutex_);
    if (!array) {
        throw std::invalid_argument("cannot read a null array");
    }
    if (options_.validate_memory
        && (sz_jvm_narrow_oop(array.address + 8, true) != array.klass
            || sz_jvm_load<std::int32_t>(array.klass + 8, true) >= 0)) {
        throw std::invalid_argument("object is not a live Java array");
    }

    const auto& known_classes = classes_view();
    std::string descriptor;
    if (const auto found = class_index_by_address_.find(array.klass);
        found != class_index_by_address_.end()) {
        descriptor = known_classes[found->second].name;
    }
    if (descriptor.empty()) {
        const auto mirror_name = class_name(array.klass);
        if (mirror_name.starts_with('[')) {
            descriptor = mirror_name;
        }
    }
    if (descriptor.size() < 2 || descriptor[0] != '[') {
        throw std::runtime_error("array class descriptor is unavailable");
    }

    const auto length = sz_jvm_load<std::uint32_t>(array.address + 12, options_.validate_memory);
    if (length > 16U * 1024U * 1024U) {
        throw std::runtime_error("array length exceeds the supported safety limit");
    }
    const auto element_descriptor = std::string_view(descriptor).substr(1);
    const auto element_size = sz_jvm_array_element_size(descriptor);

    std::vector<sz_jvm_Value> result;
    result.reserve(length);
    const auto data = array.address + 16;
    for (std::uint32_t index = 0; index < length; ++index) {
        result.push_back(value_at(data + index * element_size, element_descriptor));
    }
    return result;
}

// Larger collections are treated as corrupt reads rather than copied.
constexpr std::size_t sz_jvm_max_collection_size = 16U * 1024U * 1024U;

static bool sz_jvm_name_has(const std::string& name, std::string_view part) {
    return name.find(part) != std::string::npos;
}

// Reads the elements of a java.util collection from its fields, by the class
// name of its implementation. Wrappers (unmodifiable, synchronized, checked)
// are followed to the collection they wrap.
class sz_jvm_CollectionReader {
public:
    explicit sz_jvm_CollectionReader(const sz_jvm_Runtime& runtime) : runtime_(runtime) {}

    std::vector<sz_jvm_Value> read(sz_jvm_ObjectRef collection) {
        if (!collection) {
            throw std::runtime_error("collection backing object is null");
        }
        if (!visited_.insert(collection.address).second) {
            throw std::runtime_error("cycle detected in collection backing objects");
        }

        const auto name = runtime_.class_name(collection.klass);
        if (sz_jvm_name_has(name, "Unmodifiable") || sz_jvm_name_has(name, "Synchronized")
            || sz_jvm_name_has(name, "Checked")) {
            return read(wrapped(collection));
        }
        if (sz_jvm_name_has(name, "ArrayList") || sz_jvm_name_has(name, "Vector")
            || sz_jvm_name_has(name, "ListN")) {
            return array_list(collection, name);
        }
        if (sz_jvm_name_has(name, "List12")) {
            return list12(collection);
        }
        if (sz_jvm_name_has(name, "EmptyList") || sz_jvm_name_has(name, "EmptySet")) {
            return {};
        }
        if (sz_jvm_name_has(name, "SingletonList") || sz_jvm_name_has(name, "SingletonSet")) {
            const auto element = object_field(collection, "element");
            return element ? std::vector<sz_jvm_Value>{element} : std::vector<sz_jvm_Value>{};
        }
        if (sz_jvm_name_has(name, "ArrayDeque")) {
            return array_deque(collection);
        }
        if (sz_jvm_name_has(name, "PriorityQueue")) {
            return priority_queue(collection);
        }
        if (sz_jvm_name_has(name, "LinkedList")) {
            return linked_list(collection);
        }
        if (sz_jvm_name_has(name, "LinkedHashSet")) {
            return linked_hash_set(collection);
        }
        if (sz_jvm_name_has(name, "HashSet")) {
            return hash_set(collection);
        }
        if (sz_jvm_name_has(name, "SetN")) {
            return immutable_set(collection);
        }
        if (sz_jvm_name_has(name, "TreeSet")) {
            return tree_set(collection);
        }
        throw std::runtime_error("unsupported collection implementation: " + name);
    }

private:
    // An object field, or a null reference when the field holds anything else.
    sz_jvm_ObjectRef object_field(sz_jvm_ObjectRef object, std::string_view name) const {
        const auto value = runtime_.read_field(object, name);
        if (const auto* reference = std::get_if<sz_jvm_ObjectRef>(&value)) {
            return *reference;
        }
        return {};
    }

    // The first of `names` that holds an object.
    sz_jvm_ObjectRef first_object_field(sz_jvm_ObjectRef object,
                                        std::initializer_list<std::string_view> names) const {
        for (const auto name : names) {
            if (const auto found = object_field(object, name)) {
                return found;
            }
        }
        return {};
    }

    // An int size or cursor field, checked against the safety limit.
    std::size_t size_field(sz_jvm_ObjectRef object, std::string_view name) const {
        const auto value = runtime_.read_field(object, name);
        const auto* integer = std::get_if<std::int32_t>(&value);
        if (!integer || *integer < 0) {
            throw std::runtime_error("collection size field is invalid");
        }
        const auto size = static_cast<std::size_t>(*integer);
        if (size > sz_jvm_max_collection_size) {
            throw std::runtime_error("collection exceeds the supported safety limit");
        }
        return size;
    }

    static void check_growth(const std::vector<sz_jvm_Value>& values) {
        if (values.size() > sz_jvm_max_collection_size) {
            throw std::runtime_error("set exceeds the supported safety limit");
        }
    }

    sz_jvm_ObjectRef wrapped(sz_jvm_ObjectRef wrapper) const {
        return first_object_field(wrapper, {"c", "list", "s"});
    }

    // ArrayList, Vector, Arrays$ArrayList and List.of(...) with more than two elements.
    std::vector<sz_jvm_Value> array_list(sz_jvm_ObjectRef list, const std::string& name) const {
        auto values =
                runtime_.read_array(first_object_field(list, {"elementData", "elements", "a"}));
        std::size_t size = values.size();
        if (sz_jvm_name_has(name, "Vector")) {
            size = size_field(list, "elementCount");
        } else {
            try {
                size = size_field(list, "size");
            } catch (const std::out_of_range&) {
                // Arrays$ArrayList has no size field: the array is the list.
                if (!sz_jvm_name_has(name, "Arrays$ArrayList")) {
                    throw;
                }
            }
        }
        if (size > values.size()) {
            throw std::runtime_error("list size exceeds its backing array");
        }
        values.resize(size);
        return values;
    }

    // List.of(...) with one or two elements.
    std::vector<sz_jvm_Value> list12(sz_jvm_ObjectRef list) const {
        std::vector<sz_jvm_Value> values;
        for (const auto* name : {"e0", "e1"}) {
            if (const auto element = object_field(list, name)) {
                values.push_back(element);
            }
        }
        return values;
    }

    // A ring buffer from head (inclusive) to tail (exclusive).
    std::vector<sz_jvm_Value> array_deque(sz_jvm_ObjectRef deque) const {
        const auto values = runtime_.read_array(object_field(deque, "elements"));
        const auto head = size_field(deque, "head");
        const auto tail = size_field(deque, "tail");
        if (head >= values.size() || tail >= values.size()) {
            throw std::runtime_error("ArrayDeque cursor is outside its backing array");
        }

        std::vector<sz_jvm_Value> result;
        for (auto index = head; index != tail; index = (index + 1) % values.size()) {
            result.push_back(values[index]);
            if (result.size() > values.size()) {
                throw std::runtime_error("ArrayDeque cursor cycle is invalid");
            }
        }
        return result;
    }

    // Heap order, not priority order.
    std::vector<sz_jvm_Value> priority_queue(sz_jvm_ObjectRef queue) const {
        auto values = runtime_.read_array(object_field(queue, "queue"));
        const auto size = size_field(queue, "size");
        if (size > values.size()) {
            throw std::runtime_error("PriorityQueue size exceeds its backing array");
        }
        values.resize(size);
        return values;
    }

    std::vector<sz_jvm_Value> linked_list(sz_jvm_ObjectRef list) const {
        const auto size = size_field(list, "size");
        std::vector<sz_jvm_Value> values;
        values.reserve(size);
        for (auto node = object_field(list, "first"); node; node = object_field(node, "next")) {
            values.push_back(runtime_.read_field(node, "item"));
            if (values.size() > size) {
                throw std::runtime_error("LinkedList node chain exceeds its size");
            }
        }
        if (values.size() != size) {
            throw std::runtime_error("LinkedList node count disagrees with its size");
        }
        return values;
    }

    // Insertion order: the before/after chain of the backing LinkedHashMap.
    std::vector<sz_jvm_Value> linked_hash_set(sz_jvm_ObjectRef set) const {
        const auto map = object_field(set, "map");
        std::vector<sz_jvm_Value> values;
        auto link = runtime_.read_field(map, "head");
        for (;;) {
            const auto* node = std::get_if<sz_jvm_ObjectRef>(&link);
            if (!node) {
                throw std::runtime_error("LinkedHashMap link is invalid");
            }
            if (!*node) {
                return values;
            }
            values.push_back(runtime_.read_field(*node, "key"));
            check_growth(values);
            link = runtime_.read_field(*node, "after");
        }
    }

    // Bucket order: every chain of the backing HashMap's table.
    std::vector<sz_jvm_Value> hash_set(sz_jvm_ObjectRef set) const {
        const auto map = object_field(set, "map");
        if (!map) {
            throw std::runtime_error("HashSet has no backing map");
        }
        const auto table = object_field(map, "table");
        if (!table) {
            return {};
        }

        std::vector<sz_jvm_Value> values;
        std::unordered_set<std::uintptr_t> seen;
        for (const auto& bucket : runtime_.read_array(table)) {
            const auto* first = std::get_if<sz_jvm_ObjectRef>(&bucket);
            for (auto node = first ? *first : sz_jvm_ObjectRef{}; node;
                 node = object_field(node, "next")) {
                if (!seen.insert(node.address).second) {
                    throw std::runtime_error("cycle or duplicate node detected in HashSet");
                }
                values.push_back(runtime_.read_field(node, "key"));
                check_growth(values);
            }
        }
        return values;
    }

    // Set.of(...) with more than two elements: an open-addressing table with null gaps.
    std::vector<sz_jvm_Value> immutable_set(sz_jvm_ObjectRef set) const {
        const auto size = size_field(set, "size");
        std::vector<sz_jvm_Value> values;
        values.reserve(size);
        for (const auto& slot : runtime_.read_array(object_field(set, "elements"))) {
            if (!std::holds_alternative<std::monostate>(slot)) {
                values.push_back(slot);
            }
        }
        if (values.size() != size) {
            throw std::runtime_error("immutable set size disagrees with its elements");
        }
        return values;
    }

    // Sorted order: an in-order walk of the backing TreeMap.
    std::vector<sz_jvm_Value> tree_set(sz_jvm_ObjectRef set) const {
        std::vector<sz_jvm_Value> values;
        std::vector<sz_jvm_ObjectRef> stack;
        std::unordered_set<std::uintptr_t> seen;
        auto node = object_field(object_field(set, "m"), "root");
        while (node || !stack.empty()) {
            for (; node; node = object_field(node, "left")) {
                if (!seen.insert(node.address).second) {
                    throw std::runtime_error("cycle detected in TreeSet nodes");
                }
                stack.push_back(node);
            }
            node = stack.back();
            stack.pop_back();
            values.push_back(runtime_.read_field(node, "key"));
            check_growth(values);
            node = object_field(node, "right");
        }
        return values;
    }

    const sz_jvm_Runtime& runtime_;
    std::unordered_set<std::uintptr_t> visited_;
};

std::vector<sz_jvm_Value> sz_jvm_Runtime::read_collection(sz_jvm_ObjectRef collection) const {
    if (!collection) {
        throw std::invalid_argument("cannot read a null collection");
    }
    return sz_jvm_CollectionReader(*this).read(collection);
}

std::vector<sz_jvm_Value> sz_jvm_Runtime::read_list(sz_jvm_ObjectRef list) const {
    if (!list) {
        throw std::invalid_argument("cannot read a null list");
    }
    const auto name = class_name(list.klass);
    if (name.find("List") == std::string::npos && name.find("Vector") == std::string::npos
        && name.find("Queue") == std::string::npos && name.find("Deque") == std::string::npos) {
        throw std::invalid_argument("object is not a recognized List or Queue implementation");
    }
    return read_collection(list);
}

std::vector<sz_jvm_Value> sz_jvm_Runtime::read_set(sz_jvm_ObjectRef set) const {
    if (!set) {
        throw std::invalid_argument("cannot read a null set");
    }
    const auto name = class_name(set.klass);
    if (name.find("Set") == std::string::npos) {
        throw std::invalid_argument("object is not a recognized Set implementation");
    }
    return read_collection(set);
}

std::vector<sz_jvm_MapEntry> sz_jvm_Runtime::read_map(sz_jvm_ObjectRef map) const {
    if (!map) {
        throw std::invalid_argument("cannot read a null map");
    }
    if (options_.validate_memory && sz_jvm_narrow_oop(map.address + 8) != map.klass) {
        throw std::runtime_error("map object header changed; obtain a fresh reference");
    }

    const auto name = class_name(map.klass);

    if (name.find("Unmodifiable") != std::string::npos
        || name.find("Synchronized") != std::string::npos) {
        auto backing = read_field(map, "m");
        if (const auto* reference = std::get_if<sz_jvm_ObjectRef>(&backing)) {
            return read_map(*reference);
        }
        throw std::runtime_error("map wrapper has no backing map");
    }

    if (name.find("TreeMap") != std::string::npos) {
        const auto root_value = read_field(map, "root");
        const auto* root = std::get_if<sz_jvm_ObjectRef>(&root_value);
        std::vector<sz_jvm_MapEntry> result;
        std::vector<sz_jvm_ObjectRef> stack;
        std::unordered_set<std::uintptr_t> visited;
        auto node = root ? *root : sz_jvm_ObjectRef{};
        while (node || !stack.empty()) {
            while (node) {
                if (!visited.insert(node.address).second) {
                    throw std::runtime_error("cycle detected in TreeMap nodes");
                }
                stack.push_back(node);
                const auto left = read_field(node, "left");
                const auto* left_ref = std::get_if<sz_jvm_ObjectRef>(&left);
                node = left_ref ? *left_ref : sz_jvm_ObjectRef{};
            }
            node = stack.back();
            stack.pop_back();
            result.push_back({read_field(node, "key"), read_field(node, "value")});
            const auto right = read_field(node, "right");
            const auto* right_ref = std::get_if<sz_jvm_ObjectRef>(&right);
            node = right_ref ? *right_ref : sz_jvm_ObjectRef{};
            if (result.size() > 16U * 1024U * 1024U) {
                throw std::runtime_error("map exceeds the supported safety limit");
            }
        }
        return result;
    }

    if (name.find("HashMap") == std::string::npos
        && name.find("LinkedHashMap") == std::string::npos) {
        throw std::runtime_error("unsupported map implementation: " + name);
    }

    if (name.find("LinkedHashMap") != std::string::npos) {
        const auto head_value = read_field(map, "head");
        const auto* head = std::get_if<sz_jvm_ObjectRef>(&head_value);
        auto node = head ? *head : sz_jvm_ObjectRef{};
        std::vector<sz_jvm_MapEntry> result;
        std::unordered_set<std::uintptr_t> visited;
        while (node) {
            if (!visited.insert(node.address).second) {
                throw std::runtime_error("cycle detected in LinkedHashMap entries");
            }
            result.push_back({read_field(node, "key"), read_field(node, "value")});
            const auto after = read_field(node, "after");
            const auto* next = std::get_if<sz_jvm_ObjectRef>(&after);
            node = next ? *next : sz_jvm_ObjectRef{};
            if (result.size() > 16U * 1024U * 1024U) {
                throw std::runtime_error("map exceeds the supported safety limit");
            }
        }
        return result;
    }

    const auto table_value = read_field(map, "table");
    const auto* table = std::get_if<sz_jvm_ObjectRef>(&table_value);
    if (!table || !*table) {
        return {};
    }
    const auto buckets = read_array(*table);
    std::vector<sz_jvm_MapEntry> result;
    std::unordered_set<std::uintptr_t> visited;
    for (const auto& bucket : buckets) {
        const auto* bucket_node = std::get_if<sz_jvm_ObjectRef>(&bucket);
        auto node = bucket_node ? *bucket_node : sz_jvm_ObjectRef{};
        while (node) {
            if (!visited.insert(node.address).second) {
                throw std::runtime_error("cycle or duplicate node detected in HashMap");
            }
            result.push_back({read_field(node, "key"), read_field(node, "value")});
            const auto next_value = read_field(node, "next");
            const auto* next = std::get_if<sz_jvm_ObjectRef>(&next_value);
            node = next ? *next : sz_jvm_ObjectRef{};
            if (result.size() > 16U * 1024U * 1024U) {
                throw std::runtime_error("map exceeds the supported safety limit");
            }
        }
    }
    return result;
}

sz_jvm_GraphValue sz_jvm_Runtime::read_graph(sz_jvm_Value value, std::size_t max_depth,
                                             std::size_t max_nodes) const {
    std::unordered_set<std::uintptr_t> visited;
    std::size_t nodes_read = 0;
    std::function<sz_jvm_GraphValue(const sz_jvm_Value&, std::size_t)> expand;
    expand = [this, &visited, &nodes_read, &expand, max_depth,
              max_nodes](const sz_jvm_Value& current, std::size_t depth) -> sz_jvm_GraphValue {
        return std::visit(
                [&](const auto& item) -> sz_jvm_GraphValue {
                    using Item = std::decay_t<decltype(item)>;
                    if constexpr (!std::is_same_v<Item, sz_jvm_ObjectRef>) {
                        return sz_jvm_GraphValue{item};
                    } else {
                        if (!item) {
                            return std::monostate{};
                        }
                        if (options_.validate_memory
                            && sz_jvm_narrow_oop(item.address + 8, true) != item.klass) {
                            throw std::runtime_error(
                                    "object moved during graph read; obtain a fresh reference");
                        }
                        if (item.klass == string_klass_) {
                            const auto string = read_string(item);
                            if (!string) {
                                return std::monostate{};
                            }
                            return *string;
                        }

                        auto node = std::make_shared<sz_jvm_GraphNode>();
                        node->address = item.address;
                        node->type = class_name(item.klass);
                        if (!visited.insert(item.address).second) {
                            node->reference_only = true;
                            return node;
                        }
                        if (nodes_read >= max_nodes || depth >= max_depth) {
                            node->truncated = true;
                            return node;
                        }
                        ++nodes_read;

                        if (sz_jvm_load<std::int32_t>(item.klass + 8) < 0) {
                            node->is_array = true;
                            for (const auto& element : read_array(item)) {
                                node->elements.push_back(expand(element, depth + 1));
                            }
                            return node;
                        }

                        const bool collection_like =
                                node->type.find("List") != std::string::npos
                                || node->type.find("Set") != std::string::npos
                                || node->type.find("Vector") != std::string::npos
                                || node->type.find("Collection") != std::string::npos;
                        if (collection_like) {
                            node->is_collection = true;
                            try {
                                for (const auto& element : read_collection(item)) {
                                    node->elements.push_back(expand(element, depth + 1));
                                }
                                return node;
                            } catch (const std::runtime_error& error) {
                                if (std::string_view(error.what())
                                            .starts_with(
                                                    "unsupported collection implementation:")) {
                                    node->is_collection = false;
                                } else {
                                    throw;
                                }
                            }
                        }

                        for (const auto& field : read_all_fields(item)) {
                            node->fields.push_back(
                                    {field.name, field.descriptor, expand(field.value, depth + 1)});
                        }
                        return node;
                    }
                },
                current);
    };

    return expand(value, 0);
}
