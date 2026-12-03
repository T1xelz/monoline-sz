"""The running game's JVM, read through the layout measured for its jvm.dll.

    from sz import jvm

    vm = jvm.Jvm.open("data")                   # data folder with jvm-layout.json and formats/
    klass = vm.find_class("java/io/File")
    vm.fields(klass), vm.methods(klass)
    vm.static_value(klass, "separator")         # "\\"
    vm.class_file(klass)                        # standard .class from memory

Values come back as int, float, bool, str, None or Object; follow fields of
an Object with vm.value(obj, "a.b"), read arrays with vm.elements(obj).
"""
from sz._native import Field, Jvm, JvmError, Method, Object

__all__ = ["Field", "Jvm", "JvmError", "Method", "Object"]
