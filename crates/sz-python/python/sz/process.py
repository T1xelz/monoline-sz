"""The running game's memory, read only.

    from sz import process

    game = process.Process.find()               # stalzonew.exe, or Process(pid)
    jvm = game.module("jvm.dll")
    jvm.base, jvm.size, jvm.sections()          # sections: (name, rva, virtual_size)
    game.read(jvm.base, 2)                      # b"MZ"
    [r for r in game.regions() if r.executable]
    game.thread_environments()                  # TEB addresses
"""
from sz._native import Module, Process, ProcessError, Region

__all__ = ["Module", "Process", "ProcessError", "Region"]
