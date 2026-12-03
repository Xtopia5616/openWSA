package org.openwsa.agent;

import android.database.Cursor;
import android.database.MatrixCursor;
import android.os.CancellationSignal;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.ParcelFileDescriptor;
import android.os.ProxyFileDescriptorCallback;
import android.os.storage.StorageManager;
import android.provider.DocumentsContract.Document;
import android.provider.DocumentsContract.Root;
import android.provider.DocumentsProvider;
import android.system.ErrnoException;
import android.system.OsConstants;
import android.webkit.MimeTypeMap;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.FileNotFoundException;
import java.io.IOException;
import java.util.ArrayList;
import java.util.List;

/** SAF provider exposing host-authorised --share roots to the system file picker. */
public class OpenWsaDocuments extends DocumentsProvider {
    private static final String[] ROOT_COLS = {
        Root.COLUMN_ROOT_ID, Root.COLUMN_DOCUMENT_ID, Root.COLUMN_TITLE,
        Root.COLUMN_SUMMARY, Root.COLUMN_FLAGS, Root.COLUMN_ICON, Root.COLUMN_MIME_TYPES,
    };
    private static final String[] DOC_COLS = {
        Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME, Document.COLUMN_MIME_TYPE,
        Document.COLUMN_SIZE, Document.COLUMN_FLAGS, Document.COLUMN_LAST_MODIFIED,
    };

    private HandlerThread ioThread;
    private Handler ioHandler;

    @Override
    public boolean onCreate() {
        ioThread = new HandlerThread("openwsa-docs");
        ioThread.start();
        ioHandler = new Handler(ioThread.getLooper());
        return true;
    }

    private List<String> roots() {
        List<String> out = new ArrayList<>();
        DataClient.Reply r = Agent.DATA.call("FS_ROOTS");
        if (r.ok()) {
            JSONArray a = r.header.optJSONArray("roots");
            for (int i = 0; a != null && i < a.length(); i++) {
                out.add(a.optString(i));
            }
        }
        return out;
    }

    @Override
    public Cursor queryRoots(String[] projection) {
        MatrixCursor c = new MatrixCursor(projection != null ? projection : ROOT_COLS);
        for (String alias : roots()) {
            MatrixCursor.RowBuilder row = c.newRow();
            row.add(Root.COLUMN_ROOT_ID, alias);
            row.add(Root.COLUMN_DOCUMENT_ID, alias);
            row.add(Root.COLUMN_TITLE, "OpenWSA " + alias);
            row.add(Root.COLUMN_SUMMARY, getContext().getString(R.string.docs_root_title));
            row.add(Root.COLUMN_FLAGS, Root.FLAG_SUPPORTS_IS_CHILD);
            row.add(Root.COLUMN_ICON, android.R.drawable.ic_menu_upload);
            row.add(Root.COLUMN_MIME_TYPES, "*/*");
        }
        return c;
    }

    @Override
    public Cursor queryDocument(String documentId, String[] projection)
            throws FileNotFoundException {
        MatrixCursor c = new MatrixCursor(projection != null ? projection : DOC_COLS);
        JSONObject st = stat(documentId);
        addRow(c, documentId, st.optBoolean("is_dir"), st.optLong("size"));
        return c;
    }

    @Override
    public Cursor queryChildDocuments(String parentDocumentId, String[] projection,
            String sortOrder) throws FileNotFoundException {
        MatrixCursor c = new MatrixCursor(projection != null ? projection : DOC_COLS);
        DataClient.Reply r = call("FS_LIST", parentDocumentId);
        if (!r.ok()) {
            throw new FileNotFoundException(r.error());
        }
        JSONArray a = r.header.optJSONArray("entries");
        for (int i = 0; a != null && i < a.length(); i++) {
            JSONObject e = a.optJSONObject(i);
            if (e != null) {
                addRow(c, parentDocumentId + "/" + e.optString("name"), e.optBoolean("is_dir"),
                        e.optLong("size"));
            }
        }
        return c;
    }

    @Override
    public boolean isChildDocument(String parentDocumentId, String documentId) {
        return documentId.equals(parentDocumentId) || documentId.startsWith(parentDocumentId + "/");
    }

    @Override
    public ParcelFileDescriptor openDocument(String documentId, String mode,
            CancellationSignal signal) throws FileNotFoundException {
        final JSONObject st = stat(documentId);
        if (st.optBoolean("is_dir")) {
            throw new FileNotFoundException("is a directory");
        }
        final boolean write = mode.contains("w") || mode.contains("a");
        StorageManager sm = getContext().getSystemService(StorageManager.class);
        try {
            return sm.openProxyFileDescriptor(ParcelFileDescriptor.parseMode(mode),
                    new Proxy(documentId, st.optLong("size"), write), ioHandler);
        } catch (IOException e) {
            throw new FileNotFoundException(e.toString());
        }
    }

    private final class Proxy extends ProxyFileDescriptorCallback {
        private final String path;
        private long size;
        private final boolean writable;

        Proxy(String path, long size, boolean writable) {
            this.path = path;
            this.size = size;
            this.writable = writable;
        }

        @Override
        public long onGetSize() {
            return size;
        }

        @Override
        public int onRead(long offset, int len, byte[] data) throws ErrnoException {
            int total = 0;
            while (total < len) {
                int want = Math.min(len - total, DataClient.CHUNK);
                DataClient.Reply r = Agent.DATA.fsRead(path, offset + total, want);
                if (!r.ok()) {
                    throw new ErrnoException("read", OsConstants.EIO);
                }
                if (r.payload == null || r.payload.length == 0) {
                    break;
                }
                System.arraycopy(r.payload, 0, data, total, r.payload.length);
                total += r.payload.length;
            }
            return total;
        }

        @Override
        public int onWrite(long offset, int len, byte[] data) throws ErrnoException {
            if (!writable) {
                throw new ErrnoException("write", OsConstants.EBADF);
            }
            int total = 0;
            while (total < len) {
                int n = Math.min(len - total, DataClient.CHUNK);
                byte[] chunk = new byte[n];
                System.arraycopy(data, total, chunk, 0, n);
                DataClient.Reply r = Agent.DATA.fsWrite(path, offset + total, chunk);
                if (!r.ok()) {
                    throw new ErrnoException("write", OsConstants.EIO);
                }
                total += n;
            }
            size = Math.max(size, offset + total);
            return total;
        }

        @Override
        public void onFsync() {}

        @Override
        public void onRelease() {}
    }

    private JSONObject stat(String id) throws FileNotFoundException {
        DataClient.Reply r = call("FS_STAT", id);
        if (!r.ok()) {
            throw new FileNotFoundException(r.error());
        }
        return r.header;
    }

    private static DataClient.Reply call(String op, String path) {
        try {
            return Agent.DATA.call(new JSONObject().put("op", op).put("path", path), null);
        } catch (JSONException e) {
            return new DataClient.Reply(null, null);
        }
    }

    private static void addRow(MatrixCursor c, String id, boolean dir, long size) {
        String name = id.substring(id.lastIndexOf('/') + 1);
        MatrixCursor.RowBuilder row = c.newRow();
        row.add(Document.COLUMN_DOCUMENT_ID, id);
        row.add(Document.COLUMN_DISPLAY_NAME, name);
        row.add(Document.COLUMN_MIME_TYPE, dir ? Document.MIME_TYPE_DIR : mime(name));
        row.add(Document.COLUMN_SIZE, size);
        row.add(Document.COLUMN_FLAGS, dir ? 0 : Document.FLAG_SUPPORTS_WRITE);
        row.add(Document.COLUMN_LAST_MODIFIED, null);
    }

    private static String mime(String name) {
        int dot = name.lastIndexOf('.');
        if (dot >= 0) {
            String m = MimeTypeMap.getSingleton()
                    .getMimeTypeFromExtension(name.substring(dot + 1).toLowerCase());
            if (m != null) {
                return m;
            }
        }
        return "application/octet-stream";
    }
}
