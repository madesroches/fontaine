package dev.fontaine.remote;

import android.app.NativeActivity;
import android.content.ClipData;
import android.content.Context;
import android.content.Intent;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Canvas;
import android.graphics.ImageDecoder;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.text.Editable;
import android.text.InputType;
import android.text.Selection;
import android.text.SpannableStringBuilder;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowManager;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;
import android.view.inputmethod.TextAttribute;
import android.media.ExifInterface;
import android.provider.MediaStore;
import android.provider.OpenableColumns;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.util.ArrayList;
import java.util.List;

/**
 * NativeActivity's content view has no input connection, so the keyboard falls back to sending key
 * events and cannot swipe, suggest or move the cursor. This subclass hosts an invisible editor view
 * whose connection edits a mirror of the Rust field and reports every change back over JNI.
 */
public class FontaineActivity extends NativeActivity {
    static {
        // NativeActivity opens the library only to find ANativeActivity_onCreate; the JVM binds
        // the native methods below only for libraries loaded through System.loadLibrary.
        System.loadLibrary("fontaine_android");
    }

    /** Text, selection and composing span as the editor holds them; -1 means no composing span. */
    static native void nativeImeState(
            String text, int selStart, int selEnd, int compStart, int compEnd, int generation);

    static native void nativeImeSubmit();

    /** One picked image: the JPEG to send and an RGBA thumbnail of w x h pixels. */
    static native void nativeImagePicked(byte[] jpeg, int w, int h, byte[] rgba);

    /** An image could not be read, or the picker could not open. */
    static native void nativeImageFailed(String why);

    /** A link could not be opened. */
    static native void nativeOpenFailed();

    private static final int PICK_IMAGES = 4711;
    /** The longest edge of a sent image: what models use, and far under the host's size cap. */
    private static final int SEND_EDGE = 1568;
    private static final int THUMB_EDGE = 160;
    /** What the host accepts of one image, in bytes. */
    private static final int MAX_IMAGE_BYTES = 5 * 1024 * 1024;

    private ImeView ime;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        // NativeActivity resets the soft input mode to unspecified, and an eagerly focused text
        // editor would then raise the keyboard on every launch; show() raises it on demand.
        getWindow().setSoftInputMode(
                WindowManager.LayoutParams.SOFT_INPUT_STATE_HIDDEN
                        | WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE);
        ime = new ImeView(this);
        addContentView(ime, new ViewGroup.LayoutParams(1, 1));
        // A view that is only focusable cannot take focus in touch mode, and the input method
        // manager serves only the focused view.
        ime.setFocusableInTouchMode(true);
        ime.requestFocus();
    }

    /** Replaces the editor's content with the field's; called from the native thread. */
    public void setImeState(
            final String text,
            final int selStart,
            final int selEnd,
            final int compStart,
            final int compEnd,
            final int generation,
            final boolean wholesale) {
        runOnUiThread(
                new Runnable() {
                    @Override
                    public void run() {
                        if (ime != null) {
                            ime.apply(text, selStart, selEnd, compStart, compEnd, generation, wholesale);
                        }
                    }
                });
    }

    /** Opens the platform image picker for at most {@code max} images; called from the native thread. */
    public void pickImages(final int max) {
        runOnUiThread(
                new Runnable() {
                    @Override
                    public void run() {
                        try {
                            startActivityForResult(pickIntent(max), PICK_IMAGES);
                        } catch (RuntimeException e) {
                            nativeImageFailed("no app can pick images on this phone");
                        }
                    }
                });
    }

    /** Opens a web link in the system browser; called from the native thread. */
    public void openUrl(final String url) {
        if (!url.startsWith("http://") && !url.startsWith("https://")) {
            nativeOpenFailed();
            return;
        }
        runOnUiThread(
                new Runnable() {
                    @Override
                    public void run() {
                        try {
                            startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(url)));
                        } catch (RuntimeException e) {
                            nativeOpenFailed();
                        }
                    }
                });
    }

    private static Intent pickIntent(int max) {
        Intent intent;
        if (photoPickerAvailable()) {
            intent = new Intent(MediaStore.ACTION_PICK_IMAGES);
            // Android answers RESULT_CANCELED to a maximum of 1, so a single pick sends none.
            if (max > 1) {
                intent.putExtra(MediaStore.EXTRA_PICK_IMAGES_MAX, max);
            }
        } else {
            intent = new Intent(Intent.ACTION_GET_CONTENT);
            intent.setType("image/*");
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            if (max > 1) {
                intent.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true);
            }
        }
        return intent;
    }

    private static boolean photoPickerAvailable() {
        if (Build.VERSION.SDK_INT >= 33) {
            return true;
        }
        // The backport arrives with the R extension 2 on Android 11 and 12.
        return Build.VERSION.SDK_INT >= 30 && android.os.ext.SdkExtensions.getExtensionVersion(
                Build.VERSION_CODES.R) >= 2;
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode != PICK_IMAGES) {
            return;
        }
        final List<Uri> uris = new ArrayList<Uri>();
        if (resultCode == RESULT_OK && data != null) {
            ClipData clip = data.getClipData();
            if (clip != null) {
                for (int i = 0; i < clip.getItemCount(); i++) {
                    uris.add(clip.getItemAt(i).getUri());
                }
            } else if (data.getData() != null) {
                uris.add(data.getData());
            }
        }
        // An empty result still reaches Rust, which is how it learns the picker closed.
        final Thread worker =
                new Thread(
                        new Runnable() {
                            @Override
                            public void run() {
                                int n = 0;
                                for (Uri uri : uris) {
                                    n++;
                                    try {
                                        prepare(uri, n);
                                    } catch (Exception | OutOfMemoryError e) {
                                        nativeImageFailed(
                                                "cannot read " + labelOf(uri, n) + ": " + e.getMessage());
                                    }
                                }
                                nativeImageFailed("");
                            }
                        },
                        "fontaine-image-decode");
        worker.start();
    }

    private String labelOf(Uri uri, int n) {
        Cursor cursor = null;
        try {
            cursor = getContentResolver().query(uri, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null);
            if (cursor != null && cursor.moveToFirst()) {
                String name = cursor.getString(0);
                if (name != null && !name.isEmpty()) {
                    return name;
                }
            }
        } catch (RuntimeException e) {
            // The provider has no display name; the fallback names it.
        } finally {
            if (cursor != null) {
                cursor.close();
            }
        }
        return "image-" + n + ".jpg";
    }

    /** Decodes, scales, flattens onto white and re-encodes one image, then reports it to Rust. */
    private void prepare(Uri uri, int n) throws IOException {
        Bitmap source = decode(uri);
        try {
            Bitmap sent = scaled(source, SEND_EDGE);
            Bitmap flat = flatten(sent);
            if (flat != sent && sent != source) {
                sent.recycle();
            }
            byte[] jpeg = null;
            for (int quality = 85; quality >= 30; quality -= 15) {
                ByteArrayOutputStream out = new ByteArrayOutputStream();
                flat.compress(Bitmap.CompressFormat.JPEG, quality, out);
                jpeg = out.toByteArray();
                if (jpeg.length <= MAX_IMAGE_BYTES) {
                    break;
                }
            }
            if (jpeg == null || jpeg.length > MAX_IMAGE_BYTES) {
                throw new IOException("the image is too large");
            }
            Bitmap thumb = scaled(flat, THUMB_EDGE);
            Bitmap rgba = thumb.copy(Bitmap.Config.ARGB_8888, false);
            ByteBuffer pixels = ByteBuffer.allocate(rgba.getByteCount());
            rgba.copyPixelsToBuffer(pixels);
            nativeImagePicked(jpeg, rgba.getWidth(), rgba.getHeight(), pixels.array());
            if (rgba != thumb) {
                rgba.recycle();
            }
            if (thumb != flat) {
                thumb.recycle();
            }
            flat.recycle();
        } finally {
            if (!source.isRecycled()) {
                source.recycle();
            }
        }
    }

    private Bitmap decode(Uri uri) throws IOException {
        if (Build.VERSION.SDK_INT >= 28) {
            // ImageDecoder applies the EXIF orientation and decodes HEIC.
            ImageDecoder.Source source = ImageDecoder.createSource(getContentResolver(), uri);
            return ImageDecoder.decodeBitmap(
                    source,
                    new ImageDecoder.OnHeaderDecodedListener() {
                        @Override
                        public void onHeaderDecoded(
                                ImageDecoder decoder, ImageDecoder.ImageInfo info, ImageDecoder.Source src) {
                            decoder.setAllocator(ImageDecoder.ALLOCATOR_SOFTWARE);
                            int longest = Math.max(info.getSize().getWidth(), info.getSize().getHeight());
                            if (longest > SEND_EDGE) {
                                float f = (float) SEND_EDGE / longest;
                                decoder.setTargetSize(
                                        Math.max(1, Math.round(info.getSize().getWidth() * f)),
                                        Math.max(1, Math.round(info.getSize().getHeight() * f)));
                            }
                        }
                    });
        }
        BitmapFactory.Options bounds = new BitmapFactory.Options();
        bounds.inJustDecodeBounds = true;
        InputStream in = getContentResolver().openInputStream(uri);
        try {
            BitmapFactory.decodeStream(in, null, bounds);
        } finally {
            if (in != null) {
                in.close();
            }
        }
        int sample = 1;
        while (Math.max(bounds.outWidth, bounds.outHeight) / (sample * 2) >= SEND_EDGE) {
            sample *= 2;
        }
        BitmapFactory.Options options = new BitmapFactory.Options();
        options.inSampleSize = sample;
        in = getContentResolver().openInputStream(uri);
        Bitmap bitmap;
        try {
            bitmap = BitmapFactory.decodeStream(in, null, options);
        } finally {
            if (in != null) {
                in.close();
            }
        }
        if (bitmap == null) {
            throw new IOException("not an image");
        }
        int degrees = 0;
        in = getContentResolver().openInputStream(uri);
        try {
            int orientation =
                    new ExifInterface(in)
                            .getAttributeInt(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_NORMAL);
            if (orientation == ExifInterface.ORIENTATION_ROTATE_90) {
                degrees = 90;
            } else if (orientation == ExifInterface.ORIENTATION_ROTATE_180) {
                degrees = 180;
            } else if (orientation == ExifInterface.ORIENTATION_ROTATE_270) {
                degrees = 270;
            }
        } catch (IOException e) {
            // No EXIF block: the pixels are already upright.
        } finally {
            if (in != null) {
                in.close();
            }
        }
        if (degrees == 0) {
            return bitmap;
        }
        android.graphics.Matrix turn = new android.graphics.Matrix();
        turn.postRotate(degrees);
        Bitmap turned = Bitmap.createBitmap(bitmap, 0, 0, bitmap.getWidth(), bitmap.getHeight(), turn, true);
        bitmap.recycle();
        return turned;
    }

    /** {@code bitmap} with its longest edge at most {@code edge}; the same object when it fits. */
    private static Bitmap scaled(Bitmap bitmap, int edge) {
        int longest = Math.max(bitmap.getWidth(), bitmap.getHeight());
        if (longest <= edge) {
            return bitmap;
        }
        float f = (float) edge / longest;
        return Bitmap.createScaledBitmap(
                bitmap,
                Math.max(1, Math.round(bitmap.getWidth() * f)),
                Math.max(1, Math.round(bitmap.getHeight() * f)),
                true);
    }

    /** JPEG has no alpha: a transparent picture would turn black, so it is laid on white. */
    private static Bitmap flatten(Bitmap bitmap) {
        if (!bitmap.hasAlpha() && bitmap.getConfig() == Bitmap.Config.ARGB_8888) {
            return bitmap;
        }
        Bitmap flat = Bitmap.createBitmap(bitmap.getWidth(), bitmap.getHeight(), Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(flat);
        canvas.drawColor(0xFFFFFFFF);
        canvas.drawBitmap(bitmap, 0, 0, null);
        return flat;
    }

    public void showKeyboard() {
        runOnUiThread(
                new Runnable() {
                    @Override
                    public void run() {
                        if (ime != null) {
                            ime.show();
                        }
                    }
                });
    }

    public void hideKeyboard() {
        runOnUiThread(
                new Runnable() {
                    @Override
                    public void run() {
                        if (ime != null) {
                            ime.hide();
                        }
                    }
                });
    }

    private static final class ImeView extends View {
        private final SpannableStringBuilder mirror = new SpannableStringBuilder();
        // The generation of the last Rust push applied, echoed by every report so Rust can tell a
        // report built before that push from one built after it.
        private int generation;
        // A Rust push that arrived mid-batch waits for the batch's report, so it cannot wipe the
        // batch's edits and stamp its generation on them; only the newest is kept.
        private Connection live;
        private Runnable deferred;
        // Set while a deferred push is replayed from onCreateInputConnection, whose EditorInfo
        // already carries the state, so the input method must not be told again.
        private boolean quiet;

        ImeView(Context context) {
            super(context);
            setFocusable(true);
            setBackgroundColor(0);
            Selection.setSelection(mirror, 0, 0);
        }

        private InputMethodManager manager() {
            return (InputMethodManager) getContext().getSystemService(Context.INPUT_METHOD_SERVICE);
        }

        @Override
        public boolean onCheckIsTextEditor() {
            return true;
        }

        @Override
        public InputConnection onCreateInputConnection(EditorInfo outAttrs) {
            // One logical line that wraps: Enter submits, so a multi-line editor would make
            // keyboards insert newlines instead of offering Send.
            runDeferred(true);
            outAttrs.inputType = InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_CAP_SENTENCES;
            outAttrs.imeOptions =
                    EditorInfo.IME_ACTION_SEND
                            | EditorInfo.IME_FLAG_NO_EXTRACT_UI
                            | EditorInfo.IME_FLAG_NO_FULLSCREEN;
            outAttrs.initialSelStart = Selection.getSelectionStart(mirror);
            outAttrs.initialSelEnd = Selection.getSelectionEnd(mirror);
            Connection connection = new Connection(this);
            live = connection;
            outAttrs.initialCapsMode = connection.getCursorCapsMode(outAttrs.inputType);
            if (Build.VERSION.SDK_INT >= 30) {
                outAttrs.setInitialSurroundingText(mirror);
            }
            return connection;
        }

        private void runDeferred(boolean silently) {
            live = null;
            Runnable push = deferred;
            deferred = null;
            if (push != null) {
                quiet = silently;
                try {
                    push.run();
                } finally {
                    quiet = false;
                }
            }
        }

        void apply(
                final String text,
                final int selStart,
                final int selEnd,
                final int compStart,
                final int compEnd,
                final int generation,
                final boolean wholesale) {
            if (live != null && live.batchDepth > 0) {
                deferred =
                        new Runnable() {
                            @Override
                            public void run() {
                                applyNow(
                                        text, selStart, selEnd, compStart, compEnd, generation, wholesale);
                            }
                        };
                return;
            }
            applyNow(text, selStart, selEnd, compStart, compEnd, generation, wholesale);
        }

        private void applyNow(
                String text,
                int selStart,
                int selEnd,
                int compStart,
                int compEnd,
                int generation,
                boolean wholesale) {
            this.generation = generation;
            mirror.replace(0, mirror.length(), text);
            int length = mirror.length();
            Selection.setSelection(mirror, clamp(selStart, length), clamp(selEnd, length));
            BaseInputConnection.removeComposingSpans(mirror);
            if (compStart >= 0 && compEnd > compStart && compEnd <= length) {
                // The ranged setComposingSpans is @hide, so a bare connection over the mirror
                // sets the span through the public setComposingRegion.
                new BaseInputConnection(this, true) {
                    @Override
                    public Editable getEditable() {
                        return mirror;
                    }
                }.setComposingRegion(compStart, compEnd);
            }
            InputMethodManager manager = manager();
            if (manager == null || quiet) {
                return;
            }
            if (wholesale) {
                manager.restartInput(this);
            } else {
                manager.updateSelection(
                        this,
                        Selection.getSelectionStart(mirror),
                        Selection.getSelectionEnd(mirror),
                        BaseInputConnection.getComposingSpanStart(mirror),
                        BaseInputConnection.getComposingSpanEnd(mirror));
            }
        }

        private static int clamp(int value, int length) {
            return Math.max(0, Math.min(value, length));
        }

        void show() {
            requestFocus();
            InputMethodManager manager = manager();
            if (manager != null) {
                manager.showSoftInput(this, 0);
            }
        }

        void hide() {
            InputMethodManager manager = manager();
            if (manager != null) {
                manager.hideSoftInputFromWindow(getWindowToken(), 0);
            }
        }

        /** Tells the input method and Rust what the mirror holds now. */
        void report() {
            int selStart = Selection.getSelectionStart(mirror);
            int selEnd = Selection.getSelectionEnd(mirror);
            int compStart = BaseInputConnection.getComposingSpanStart(mirror);
            int compEnd = BaseInputConnection.getComposingSpanEnd(mirror);
            // BaseInputConnection does not do this, and without it the keyboard's idea of the
            // cursor and composing word goes stale.
            InputMethodManager manager = manager();
            if (manager != null) {
                manager.updateSelection(this, selStart, selEnd, compStart, compEnd);
            }
            nativeImeState(mirror.toString(), selStart, selEnd, compStart, compEnd, generation);
        }

        private final class Connection extends BaseInputConnection {
            // BaseInputConnection keeps no batch depth; while it is above 0 the mirror is only
            // marked dirty and reported once when the keyboard ends the batch.
            private int batchDepth;
            private boolean dirty;

            Connection(View view) {
                super(view, true);
            }

            @Override
            public Editable getEditable() {
                return mirror;
            }

            private void changed() {
                dirty = true;
                if (batchDepth == 0) {
                    flush();
                }
            }

            private void flush() {
                dirty = false;
                report();
            }

            @Override
            public boolean beginBatchEdit() {
                batchDepth++;
                return true;
            }

            @Override
            public boolean endBatchEdit() {
                if (batchDepth > 0) {
                    batchDepth--;
                }
                if (batchDepth == 0 && dirty) {
                    flush();
                }
                if (batchDepth == 0 && live == this) {
                    Runnable push = deferred;
                    deferred = null;
                    if (push != null) {
                        push.run();
                    }
                }
                return batchDepth > 0;
            }

            @Override
            public void closeConnection() {
                super.closeConnection();
                // A keyboard that dies mid-batch never calls endBatchEdit.
                batchDepth = 0;
                if (dirty) {
                    flush();
                }
                if (live == this) {
                    Runnable push = deferred;
                    deferred = null;
                    if (push != null) {
                        push.run();
                    }
                }
            }

            @Override
            public boolean commitText(CharSequence text, int newCursorPosition) {
                boolean done = super.commitText(text, newCursorPosition);
                changed();
                return done;
            }

            @Override
            public boolean setComposingText(CharSequence text, int newCursorPosition) {
                boolean done = super.setComposingText(text, newCursorPosition);
                changed();
                return done;
            }

            @Override
            public boolean setComposingRegion(int start, int end) {
                boolean done = super.setComposingRegion(start, end);
                changed();
                return done;
            }

            @Override
            public boolean finishComposingText() {
                boolean done = super.finishComposingText();
                changed();
                return done;
            }

            @Override
            public boolean deleteSurroundingText(int beforeLength, int afterLength) {
                boolean done = super.deleteSurroundingText(beforeLength, afterLength);
                changed();
                return done;
            }

            @Override
            public boolean deleteSurroundingTextInCodePoints(int beforeLength, int afterLength) {
                boolean done = super.deleteSurroundingTextInCodePoints(beforeLength, afterLength);
                changed();
                return done;
            }

            @Override
            public boolean setSelection(int start, int end) {
                boolean done = super.setSelection(start, end);
                changed();
                return done;
            }

            @Override
            public boolean replaceText(
                    int start,
                    int end,
                    CharSequence text,
                    int newCursorPosition,
                    TextAttribute textAttribute) {
                boolean done = super.replaceText(start, end, text, newCursorPosition, textAttribute);
                changed();
                return done;
            }

            @Override
            public boolean performEditorAction(int actionCode) {
                if (actionCode == EditorInfo.IME_ACTION_SEND
                        || actionCode == EditorInfo.IME_ACTION_DONE
                        || actionCode == EditorInfo.IME_ACTION_GO) {
                    nativeImeSubmit();
                    return true;
                }
                return super.performEditorAction(actionCode);
            }
        }
    }
}
