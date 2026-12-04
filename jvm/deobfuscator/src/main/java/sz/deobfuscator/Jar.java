package sz.deobfuscator;

import java.io.IOException;
import java.io.OutputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.zip.CRC32;
import java.util.zip.ZipEntry;
import java.util.zip.ZipFile;
import java.util.zip.ZipOutputStream;

/**
 * A jar read fully into memory, written back with the same entry order, times
 * and compression, so that only the changed bytes differ.
 */
public final class Jar {
    /** One entry: its zip header and its bytes. */
    public record Entry(ZipEntry header, byte[] data) {
        public String name() {
            return header.getName();
        }

        /** A class file: a `.class` name and the CAFEBABE magic (archives keep empty `.class` stubs). */
        public boolean isClass() {
            return name().endsWith(".class")
                && data.length > 4
                && (data[0] & 0xff) == 0xca
                && (data[1] & 0xff) == 0xfe
                && (data[2] & 0xff) == 0xba
                && (data[3] & 0xff) == 0xbe;
        }

        public Entry withData(byte[] changed) {
            return new Entry(header, changed);
        }
    }

    private final List<Entry> entries;

    private Jar(List<Entry> entries) {
        this.entries = entries;
    }

    public static Jar read(Path path) throws IOException {
        List<Entry> entries = new ArrayList<>();

        try (ZipFile zip = new ZipFile(path.toFile())) {
            for (ZipEntry header : Collections.list(zip.entries())) {
                try (var input = zip.getInputStream(header)) {
                    entries.add(new Entry(header, input.readAllBytes()));
                }
            }
        }

        return new Jar(entries);
    }

    public List<Entry> entries() {
        return entries;
    }

    /** A jar with the same headers and new bytes, one per entry in the same order. */
    public Jar withData(List<byte[]> data) {
        if (data.size() != entries.size()) {
            throw new IllegalArgumentException(data.size() + " entries for a jar of " + entries.size());
        }

        List<Entry> changed = new ArrayList<>(entries.size());
        for (int index = 0; index < entries.size(); index++) {
            changed.add(entries.get(index).withData(data.get(index)));
        }
        return new Jar(changed);
    }

    /** Write through a temporary file, so a failed write never leaves half a jar. */
    public void write(Path path) throws IOException {
        Path temporary = path.resolveSibling(path.getFileName() + ".tmp");

        try (OutputStream file = Files.newOutputStream(temporary);
             ZipOutputStream zip = new ZipOutputStream(file)) {
            for (Entry entry : entries) {
                zip.putNextEntry(copyHeader(entry));
                zip.write(entry.data());
                zip.closeEntry();
            }
        }

        Files.move(temporary, path, StandardCopyOption.REPLACE_EXISTING);
    }

    private static ZipEntry copyHeader(Entry entry) {
        ZipEntry header = new ZipEntry(entry.name());
        header.setTime(entry.header().getTime());
        header.setMethod(entry.header().getMethod());

        // A stored entry must declare its size and CRC up front.
        if (entry.header().getMethod() == ZipEntry.STORED) {
            CRC32 crc = new CRC32();
            crc.update(entry.data());
            header.setSize(entry.data().length);
            header.setCompressedSize(entry.data().length);
            header.setCrc(crc.getValue());
        }

        return header;
    }
}
