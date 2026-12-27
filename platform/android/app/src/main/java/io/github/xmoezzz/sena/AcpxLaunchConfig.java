package io.github.xmoezzz.sena;

import android.content.Context;

import java.io.File;
import java.io.FileOutputStream;
import java.nio.charset.StandardCharsets;

/**
 * Launch contract between the library launcher and the ACPX engine
 * ({@code libacpx_engine.so}, started through {@code android.app.NativeActivity}).
 *
 * <p>The engine's {@code android_main} reads two one-line marker files from the
 * app's internal data directory at startup:</p>
 * <ul>
 *   <li>{@code game_root.txt} - the game root directory that holds
 *       {@code data.bin} / {@code script.bin}.</li>
 *   <li>{@code acpx_user_root.txt} - optional per-game user data directory, so
 *       two library entries do not share one config/save store.</li>
 * </ul>
 *
 * <p>The files are rewritten on every launch, so the NativeActivity started
 * right after a write always sees the tapped entry.</p>
 */
public final class AcpxLaunchConfig {

    private AcpxLaunchConfig() {}

    public static void write(Context ctx, String gameId, String gameRootUtf8) throws Exception {
        if (gameRootUtf8 == null || gameRootUtf8.isEmpty()) {
            throw new IllegalArgumentException("empty game root");
        }
        File filesDir = ctx.getFilesDir();
        //noinspection ResultOfMethodCallIgnored
        filesDir.mkdirs();

        File userRoot = userRootFor(ctx, gameId);
        //noinspection ResultOfMethodCallIgnored
        userRoot.mkdirs();

        writeFile(new File(filesDir, "game_root.txt"), gameRootUtf8);
        writeFile(new File(filesDir, "acpx_user_root.txt"), userRoot.getAbsolutePath());
    }

    /** Per-game user data directory: {@code <filesDir>/acpx/<gameId>}. */
    private static File userRootFor(Context ctx, String gameId) {
        String safe = gameId == null || gameId.isEmpty() ? "default" : gameId.replaceAll("[^A-Za-z0-9_-]", "_");
        return new File(new File(ctx.getFilesDir(), "acpx"), safe);
    }

    private static void writeFile(File f, String line) throws Exception {
        try (FileOutputStream out = new FileOutputStream(f, false)) {
            out.write((line + "\n").getBytes(StandardCharsets.UTF_8));
        }
    }
}
