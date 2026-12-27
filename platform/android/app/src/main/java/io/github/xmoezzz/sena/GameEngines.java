package io.github.xmoezzz.sena;

import androidx.annotation.Nullable;

import java.io.File;
import java.io.FileInputStream;
import java.io.InputStream;
import java.util.Locale;

/**
 * Detects which engine a game root belongs to and stores the engine ids
 * persisted with library entries.
 *
 * <ul>
 *   <li>{@link #ACPX} - ESCUDE ACPX games: {@code data.bin} opening with the
 *       8-byte "ESC-ARC2" archive magic ({@code script.bin} next to it holds
 *       the bytecode pool).</li>
 *   <li>{@link #SENA} - SoftPAL games: {@code data.pac} (ARCHIVE.DAT lives
 *       inside it), optionally with a loose root {@code SYSTEM.INI} /
 *       {@code ARCHIVE.DAT}.</li>
 * </ul>
 *
 * Detection is intentionally byte-level and dependency-free so the launcher
 * can classify a folder before any native library is loaded. Unknown roots
 * fall back to {@link #SENA}, which is what the launcher always did.
 */
public final class GameEngines {

    public static final String SENA = "sena";
    public static final String ACPX = "acpx";

    private static final byte[] ESC_ARC2_MAGIC = ascii("ESC-ARC2");

    private GameEngines() {}

    /** Label for the launcher tile badge. */
    public static String label(@Nullable String engine) {
        return ACPX.equals(engine) ? "ACPX" : "SoftPal";
    }

    /** Normalises a persisted engine id to a known value. */
    public static String normalize(@Nullable String engine) {
        return ACPX.equals(engine) ? ACPX : SENA;
    }

    /**
     * Classifies a game root directory by its archive markers. Never throws:
     * an unreadable root keeps the {@link #SENA} fallback.
     */
    public static String detect(@Nullable File root) {
        if (root == null || !root.isDirectory()) {
            return SENA;
        }
        File dataBin = findCaseInsensitive(root, "data.bin");
        if (dataBin != null && hasArchiveMagic(dataBin)) {
            return ACPX;
        }
        if (findCaseInsensitive(root, "data.pac") != null) {
            return SENA;
        }
        if (findCaseInsensitive(root, "SYSTEM.INI") != null
                || findCaseInsensitive(root, "ARCHIVE.DAT") != null) {
            return SENA;
        }
        return SENA;
    }

    /**
     * The ACPX archives all start with the plain "ESC-ARC2" container magic;
     * the key stream only starts after that header.
     */
    private static boolean hasArchiveMagic(File f) {
        try (InputStream in = new FileInputStream(f)) {
            byte[] head = new byte[8];
            int read = 0;
            while (read < head.length) {
                int n = in.read(head, read, head.length - read);
                if (n < 0) break;
                read += n;
            }
            if (read != head.length) {
                return false;
            }
            for (int i = 0; i < head.length; i++) {
                if (head[i] != ESC_ARC2_MAGIC[i]) {
                    return false;
                }
            }
            return true;
        } catch (Throwable t) {
            return false;
        }
    }

    @Nullable
    private static File findCaseInsensitive(File root, String name) {
        File direct = new File(root, name);
        if (direct.isFile()) {
            return direct;
        }
        File[] kids = root.listFiles();
        if (kids == null) {
            return null;
        }
        String lower = name.toLowerCase(Locale.US);
        for (File kid : kids) {
            if (kid.isFile() && kid.getName().toLowerCase(Locale.US).equals(lower)) {
                return kid;
            }
        }
        return null;
    }

    private static byte[] ascii(String s) {
        byte[] out = new byte[s.length()];
        for (int i = 0; i < out.length; i++) {
            out[i] = (byte) s.charAt(i);
        }
        return out;
    }
}
