package szdeob.runtime;

import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.net.URL;
import java.net.URLClassLoader;
import java.nio.charset.StandardCharsets;
import java.security.CodeSource;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.security.cert.Certificate;
import java.util.jar.Attributes;
import java.util.jar.JarEntry;
import java.util.jar.JarFile;
import java.util.jar.Manifest;

/** Loads encrypted records through the target JVM's ordinary defineClass path. */
public class E629ArchiveLoader extends URLClassLoader {
    private final JarFile archive;
    private final URL location;
    private final Manifest manifest;
    private final byte[] salt;
    private final MessageDigest digest;
    private boolean closed;

    public E629ArchiveLoader(File file, String saltHex, ClassLoader parent) throws IOException {
        super(new URL[] {file.toURI().toURL()}, parent);
        if (saltHex.length() != 32) {
            throw new IllegalArgumentException("E629 salt must contain 32 hexadecimal digits");
        }
        salt = new byte[16];
        for (int index = 0; index < salt.length; index++) {
            int high = Character.digit(saltHex.charAt(index * 2), 16);
            int low = Character.digit(saltHex.charAt(index * 2 + 1), 16);
            if (high < 0 || low < 0) {
                throw new IllegalArgumentException("invalid E629 salt");
            }
            salt[index] = (byte) ((high << 4) | low);
        }
        try {
            digest = MessageDigest.getInstance("MD5");
        } catch (NoSuchAlgorithmException failure) {
            throw new IllegalStateException("MD5 unavailable", failure);
        }
        location = file.toURI().toURL();
        archive = new JarFile(file, false);
        try {
            manifest = archive.getManifest();
        } catch (IOException failure) {
            try {
                archive.close();
            } catch (IOException closeFailure) {
                failure.addSuppressed(closeFailure);
            }
            throw failure;
        }
    }

    @Override
    protected synchronized Class<?> findClass(String name) throws ClassNotFoundException {
        if (closed) {
            throw new ClassNotFoundException(name);
        }
        digest.reset();
        digest.update(name.replace('.', '/').getBytes(StandardCharsets.UTF_8));
        byte[] hash = digest.digest(salt);
        char[] key = new char[hash.length * 2];
        for (int index = 0; index < hash.length; index++) {
            key[index * 2] = Character.forDigit((hash[index] & 255) >>> 4, 16);
            key[index * 2 + 1] = Character.forDigit(hash[index] & 15, 16);
        }
        JarEntry entry = archive.getJarEntry(new String(key));
        if (entry == null) {
            throw new ClassNotFoundException(name);
        }
        byte[] record;
        try (InputStream input = archive.getInputStream(entry)) {
            record = input.readAllBytes();
        } catch (IOException failure) {
            throw new ClassNotFoundException(name, failure);
        }
        int separator = name.lastIndexOf('.');
        if (separator >= 0) {
            String packageName = name.substring(0, separator);
            Package defined = getDefinedPackage(packageName);
            if (defined == null) {
                if (manifest == null) {
                    definePackage(packageName, null, null, null, null, null, null, null);
                } else {
                    definePackage(packageName, manifest, location);
                }
            } else if (defined.isSealed()) {
                if (!defined.isSealed(location)) {
                    throw new SecurityException("sealed package belongs to another archive");
                }
            } else if (isSealed(packageName)) {
                throw new SecurityException("cannot seal an already defined package");
            }
        }
        CodeSource source = new CodeSource(location, (Certificate[]) null);
        return defineClass(name, record, 0, record.length, source);
    }

    private boolean isSealed(String packageName) {
        if (manifest == null) {
            return false;
        }
        Attributes attributes = manifest.getAttributes(packageName.replace('.', '/').concat("/"));
        String value = attributes == null ? null : attributes.getValue(Attributes.Name.SEALED);
        if (value == null) {
            value = manifest.getMainAttributes().getValue(Attributes.Name.SEALED);
        }
        return "true".equalsIgnoreCase(value);
    }

    @Override
    public synchronized void close() throws IOException {
        closed = true;
        try (archive) {
            super.close();
        }
    }
}
