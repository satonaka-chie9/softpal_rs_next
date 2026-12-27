package io.github.xmoezzz.sena;

import android.content.Context;
import android.net.Uri;
import android.os.Environment;
import android.provider.DocumentsContract;

import androidx.annotation.Nullable;
import androidx.documentfile.provider.DocumentFile;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.UUID;

public final class GameLibrary {

    private final Context ctx;
    private final File libraryFile;

    // For cleanup if import fails
    private volatile File lastPartialDir = null;

    public GameLibrary(Context ctx) {
        this.ctx = ctx.getApplicationContext();
        File base = new File(this.ctx.getFilesDir(), "SenaLauncher");
        //noinspection ResultOfMethodCallIgnored
        base.mkdirs();
        this.libraryFile = new File(base, "library.json");
    }

    public List<GameEntry> load() {
        try {
            if (!libraryFile.isFile()) {
                return new ArrayList<>();
            }
            byte[] data;
            try (InputStream in = new FileInputStream(libraryFile)) {
                java.io.ByteArrayOutputStream baos = new java.io.ByteArrayOutputStream();
                byte[] buf = new byte[8192];
                int n;
                while ((n = in.read(buf)) >= 0) {
                    if (n > 0) baos.write(buf, 0, n);
                }
                data = baos.toByteArray();
            }
            String s = new String(data, StandardCharsets.UTF_8);
            JSONArray arr = new JSONArray(s);
            List<GameEntry> out = new ArrayList<>();
            for (int i = 0; i < arr.length(); i++) {
                JSONObject o = arr.getJSONObject(i);
                out.add(new GameEntry(
                        o.optString("id"),
                        o.optString("title", "Untitled"),
                        o.optString("rootPath"),
                        o.optLong("addedAt", 0L),
                        o.optString("coverPath", null),
                        o.optString("nls", NlsOption.SHIFT_JIS.value),
                        o.optString("lang", LangOption.DEFAULT.value),
                        // Older libraries have no engine field; normalize keeps
                        // them on the SoftPal player they always used.
                        o.optString("engine", GameEngines.SENA)
                ));
            }
            return out;
        } catch (Throwable t) {
            return new ArrayList<>();
        }
    }

    private void save(List<GameEntry> entries) throws Exception {
        JSONArray arr = new JSONArray();
        for (GameEntry e : entries) {
            JSONObject o = new JSONObject();
            o.put("id", e.id);
            o.put("title", e.title);
            o.put("rootPath", e.rootPath);
            o.put("addedAt", e.addedAtEpochMs);
            if (e.coverPath != null && !e.coverPath.isEmpty()) {
                o.put("coverPath", e.coverPath);
            }
            o.put("nls", NlsOption.fromValue(e.nls).value);
            o.put("lang", LangOption.fromValue(e.lang).value);
            o.put("engine", GameEngines.normalize(e.engine));
            arr.put(o);
        }
        byte[] data = arr.toString(2).getBytes(StandardCharsets.UTF_8);
        try (OutputStream out = new FileOutputStream(libraryFile, false)) {
            out.write(data);
        }
    }

    /**
     * Import the selected folder in no-copy mode.
     *
     * We only record a directly accessible filesystem path and do not duplicate data.
     *
     * The caller then records the draft via {@link #addImportedGame(ImportedGameDraft)}.
     */
    public ImportedGameDraft importFromTreeUri(Uri treeUri, String nls, String lang) throws Exception {
        DocumentFile tree = DocumentFile.fromTreeUri(ctx, treeUri);
        if (tree == null || !tree.isDirectory()) {
            throw new IllegalArgumentException("Selected URI is not a directory");
        }

        // No-copy mode: SAF tree must be mappable to a directly accessible path.
        String directRootPath = tryResolveDirectRootPath(treeUri);
        if (directRootPath == null || directRootPath.isEmpty()) {
            throw new IllegalStateException("Selected folder provider is not supported in no-copy mode. Please select a local storage folder.");
        }

        File directRoot = new File(directRootPath);
        if (!directRoot.isDirectory()) {
            throw new IllegalStateException("Selected folder path is not accessible: " + directRootPath);
        }

        // Auto-detect the engine before the display info so ACPX roots do not
        // pay for the SoftPal native title/cover probe and the tile can badge
        // the engine it will launch.
        String engine = GameEngines.detect(directRoot);
        GameDisplayInfo info = GameDisplayInfo.fromGameRoot(directRoot, engine);

        return new ImportedGameDraft(
                UUID.randomUUID().toString(),
                info.name,
                directRoot.getAbsolutePath(),
                System.currentTimeMillis(),
                info.coverPath,
                NlsOption.fromValue(nls).value,
                LangOption.fromValue(lang).value,
                engine
        );
    }

    @Nullable
    private static String tryResolveDirectRootPath(Uri treeUri) {
        if (treeUri == null) return null;
        if (!"content".equalsIgnoreCase(treeUri.getScheme())) return null;

        try {
            String authority = treeUri.getAuthority();
            if (!"com.android.externalstorage.documents".equals(authority)) {
                return null;
            }

            String docId = DocumentsContract.getTreeDocumentId(treeUri);
            if (docId == null || docId.isEmpty()) return null;

            String[] parts = docId.split(":", 2);
            if (parts.length < 1) return null;

            String volume = parts[0];
            String relative = parts.length > 1 ? parts[1] : "";

            File base;
            if ("primary".equalsIgnoreCase(volume)) {
                base = Environment.getExternalStorageDirectory();
            } else {
                // Common pattern for removable storage volume names.
                base = new File("/storage", volume);
            }

            if (base == null) return null;

            if (relative == null || relative.isEmpty()) {
                return base.getAbsolutePath();
            }
            return new File(base, relative).getAbsolutePath();
        } catch (Throwable ignored) {
            return null;
        }
    }

    public GameEntry addImportedGame(ImportedGameDraft draft) throws Exception {
        if (draft == null) {
            throw new IllegalArgumentException("draft is null");
        }

        GameEntry entry = new GameEntry(draft.id, draft.title, draft.rootPath, draft.addedAtEpochMs, draft.coverPath, draft.nls, draft.lang, draft.engine);

        List<GameEntry> all = load();
        all.add(0, entry);
        save(all);
        return entry;
    }

    public void updateNls(GameEntry entry, String nls) throws Exception {
        if (entry == null) return;
        List<GameEntry> all = load();
        String value = NlsOption.fromValue(nls).value;
        for (int i = 0; i < all.size(); i++) {
            GameEntry e = all.get(i);
            if (e.id.equals(entry.id)) {
                all.set(i, new GameEntry(e.id, e.title, e.rootPath, e.addedAtEpochMs, e.coverPath, value, e.lang, e.engine));
                break;
            }
        }
        save(all);
    }

    public void updateLang(GameEntry entry, String lang) throws Exception {
        if (entry == null) return;
        List<GameEntry> all = load();
        String value = LangOption.fromValue(lang).value;
        for (int i = 0; i < all.size(); i++) {
            GameEntry e = all.get(i);
            if (e.id.equals(entry.id)) {
                all.set(i, new GameEntry(e.id, e.title, e.rootPath, e.addedAtEpochMs, e.coverPath, e.nls, value, e.engine));
                break;
            }
        }
        save(all);
    }

    /** A staged import result that has not been added to the library yet. */
    public static final class ImportedGameDraft {
        public final String id;
        public final String title;
        public final String rootPath;
        public final long addedAtEpochMs;
        @Nullable public final String coverPath;
        public final String nls;
        public final String lang;
        public final String engine;

        public ImportedGameDraft(String id, String title, String rootPath, long addedAtEpochMs, @Nullable String coverPath, String nls, String lang) {
            this(id, title, rootPath, addedAtEpochMs, coverPath, nls, lang, GameEngines.SENA);
        }

        public ImportedGameDraft(String id, String title, String rootPath, long addedAtEpochMs, @Nullable String coverPath, String nls, String lang, String engine) {
            this.id = id;
            this.title = title;
            this.rootPath = rootPath;
            this.addedAtEpochMs = addedAtEpochMs;
            this.coverPath = coverPath;
            this.nls = NlsOption.fromValue(nls).value;
            this.lang = LangOption.fromValue(lang).value;
            this.engine = GameEngines.normalize(engine);
        }
    }

    public void cleanupPartialImport() {
        File dir = lastPartialDir;
        if (dir != null) {
            deleteRecursively(dir);
            lastPartialDir = null;
        }
    }

    private void copyTree(DocumentFile src, File dst) throws Exception {
        if (src.isDirectory()) {
            if (!dst.exists()) {
                //noinspection ResultOfMethodCallIgnored
                dst.mkdirs();
            }
            DocumentFile[] children = src.listFiles();
            if (children == null) return;
            for (DocumentFile child : children) {
                String name = child.getName();
                if (name == null) continue;
                File childDst = new File(dst, name);
                copyTree(child, childDst);
            }
        } else {
            try (InputStream in = ctx.getContentResolver().openInputStream(src.getUri());
                 OutputStream out = new FileOutputStream(dst)) {
                if (in == null) {
                    throw new IllegalStateException("Failed to open: " + src.getUri());
                }
                byte[] buf = new byte[1024 * 256];
                int n;
                while ((n = in.read(buf)) >= 0) {
                    if (n > 0) out.write(buf, 0, n);
                }
            }
        }
    }

    private static void deleteRecursively(File f) {
        if (f == null || !f.exists()) return;
        if (f.isDirectory()) {
            File[] kids = f.listFiles();
            if (kids != null) {
                for (File k : kids) deleteRecursively(k);
            }
        }
        //noinspection ResultOfMethodCallIgnored
        f.delete();
    }
}
