r"""STALZONE class archives: tables, record cipher, records into class files.

    from sz import archive

    build = archive.Build.for_game(r"...\bin_global", "data")
    jar = archive.Archive(r"...\bin_global\classes.jar")
    record = build.record(jar, "java/lang/Object")
    record.stream, record.scalars          # after the cipher, after the scalar layer
    build.restore(record).data             # standard class file
"""
from sz._native import Archive, ArchiveError, Build, Class, Record

__all__ = ["Archive", "ArchiveError", "Build", "Class", "Record"]
