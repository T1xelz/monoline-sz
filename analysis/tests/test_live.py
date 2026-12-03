"""sz.process and sz.jvm on the running game; skipped when it is not running.

Values checked are fixed by the JDK, not by this run of the game.
"""
from pathlib import Path

import pytest

from sz import jvm, process

DATA = Path(__file__).resolve().parents[2] / "data"

try:
    GAME = process.Process.find()
except process.ProcessError:
    GAME = None

pytestmark = pytest.mark.skipif(GAME is None, reason="the game is not running")


@pytest.fixture(scope="module")
def vm():
    return jvm.Jvm.open(DATA, pid=GAME.pid)


def test_memory_of_jvm_dll():
    module = GAME.module("jvm.dll")
    assert module.read(0, 2) == b"MZ" == GAME.read(module.base, 2)
    assert GAME.region_at(module.base).allocation_base == module.base
    assert module.sections()
    assert GAME.thread_environments()
    assert any(region.executable for region in GAME.regions(module.base, module.base + module.size))


def test_classes_and_names(vm):
    names = dict(vm.classes())
    assert len(names) > 100
    version = vm.find_class("org.lwjgl.Version")
    assert names["org.lwjgl.Version"] == version == vm.find_class("org/lwjgl/Version")
    assert vm.class_name(version) == "org/lwjgl/Version"
    assert vm.class_name(vm.superclasses(version)[-1]) == "java/lang/Object"
    with pytest.raises(jvm.JvmError):
        vm.find_class("no/such/Class")


def test_fields_and_methods(vm):
    version = vm.find_class("org/lwjgl/Version")
    major = next(field for field in vm.fields(version) if field.name == "VERSION_MAJOR")
    assert (major.descriptor, major.is_static, major.klass) == ("I", True, version)

    get = next(method for method in vm.methods(version) if method.name == "getVersion")
    assert get.descriptor == "()Ljava/lang/String;"
    assert get.code and get.code_address and get.max_stack >= 1


def test_class_file(vm):
    data = vm.class_file(vm.find_class("org/lwjgl/Version"))
    assert data[:4] == bytes.fromhex("cafebabe")
    assert b"org/lwjgl/Version" in data and b"getVersion" in data


def test_statics_objects_and_arrays(vm):
    # LWJGL 3.3.5, shipped with the client.
    version = vm.find_class("org/lwjgl/Version")
    assert vm.static_value(version, "VERSION_MAJOR") == 3
    assert vm.static_value(version, "versionPlain") == "3.3.5"

    build_type = vm.static_value(version, "BUILD_TYPE")
    assert isinstance(build_type, jvm.Object)
    assert vm.object(build_type.address) == build_type
    name = vm.value(build_type, "name")
    assert vm.static_value(version, "BUILD_TYPE", "name") == name

    values = vm.static_value(build_type.klass, "$VALUES")
    assert build_type in vm.elements(values)
    assert vm.elements(values, 1, 1) == vm.elements(values)[1:2]
