package io.github.astroplanet04.astrodesk;

import android.app.NativeActivity;
import android.content.Context;
import android.graphics.Insets;
import android.os.Build;
import android.os.Bundle;
import android.text.InputType;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;
import android.window.OnBackInvokedDispatcher;

/**
 * NativeActivity non riceve il testo della tastiera virtuale (solo alcuni tasti): una vista
 * invisibile lo raccoglie e lo passa a Rust. Qui stanno anche schermo intero e margini.
 */
public final class MainActivity extends NativeActivity {
    static {
        // Serve perché Java trovi i metodi native; NativeActivity riusa la stessa libreria
        System.loadLibrary("astrodesk_android");
    }

    // Implementati in crates/android/src/sistema.rs
    private static native void testo(String testo);

    private static native void cancella(int quanti);

    private static native void indietro();

    private static native void margini(
            int sinistra, int sopra, int destra, int sotto, boolean tastiera);

    private Campo campo;

    @Override
    protected void onCreate(Bundle stato) {
        if (Build.VERSION.SDK_INT >= 28) {
            WindowManager.LayoutParams p = getWindow().getAttributes();
            p.layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
            getWindow().setAttributes(p);
        }
        super.onCreate(stato);
        campo = new Campo(this);
        addContentView(campo, new ViewGroup.LayoutParams(1, 1));
        getWindow().getDecorView().setOnApplyWindowInsetsListener(this::misura);
        // Prima di Android 13 Indietro finisce nella coda nativa e non fa nulla
        if (Build.VERSION.SDK_INT >= 33) {
            getOnBackInvokedDispatcher()
                    .registerOnBackInvokedCallback(
                            OnBackInvokedDispatcher.PRIORITY_DEFAULT, MainActivity::indietro);
        }
    }

    @Override
    protected void onDestroy() {
        // Il ciclo degli eventi nativo non può ripartire: la prossima apertura usa un processo nuovo
        android.os.Process.killProcess(android.os.Process.myPid());
    }

    @SuppressWarnings("deprecation")
    private WindowInsets misura(View vista, WindowInsets w) {
        if (Build.VERSION.SDK_INT >= 30) {
            Insets i =
                    w.getInsets(
                            WindowInsets.Type.systemBars()
                                    | WindowInsets.Type.displayCutout()
                                    | WindowInsets.Type.ime());
            margini(i.left, i.top, i.right, i.bottom, w.isVisible(WindowInsets.Type.ime()));
        } else {
            int sotto = w.getSystemWindowInsetBottom();
            // Prima di Android 11 la tastiera si riconosce solo dall'altezza
            boolean tastiera = sotto > 150 * getResources().getDisplayMetrics().density;
            margini(
                    w.getSystemWindowInsetLeft(),
                    w.getSystemWindowInsetTop(),
                    w.getSystemWindowInsetRight(),
                    sotto,
                    tastiera);
        }
        return vista.onApplyWindowInsets(w);
    }

    /** Chiamato da Rust. */
    public void tastiera(boolean mostra) {
        runOnUiThread(
                () -> {
                    InputMethodManager imm =
                            (InputMethodManager) getSystemService(Context.INPUT_METHOD_SERVICE);
                    if (mostra) {
                        campo.requestFocus();
                        imm.restartInput(campo);
                        imm.showSoftInput(campo, 0);
                    } else {
                        imm.hideSoftInputFromWindow(campo.getWindowToken(), 0);
                    }
                });
    }

    /** Chiamato da Rust: durante la sessione niente barre di sistema e schermo sempre acceso. */
    @SuppressWarnings("deprecation")
    public void schermoIntero(boolean attivo) {
        runOnUiThread(
                () -> {
                    if (attivo) {
                        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
                    } else {
                        getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
                    }
                    if (Build.VERSION.SDK_INT >= 30) {
                        WindowInsetsController c = getWindow().getInsetsController();
                        if (c == null) {
                            return;
                        }
                        if (attivo) {
                            c.setSystemBarsBehavior(
                                    WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
                            c.hide(WindowInsets.Type.systemBars());
                        } else {
                            c.show(WindowInsets.Type.systemBars());
                        }
                    } else {
                        int intero =
                                View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                                        | View.SYSTEM_UI_FLAG_FULLSCREEN
                                        | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION;
                        getWindow().getDecorView().setSystemUiVisibility(attivo ? intero : 0);
                    }
                });
    }

    private static final class Campo extends View {
        Campo(Context c) {
            super(c);
            setFocusable(true);
            setFocusableInTouchMode(true);
        }

        @Override
        public boolean onCheckIsTextEditor() {
            return true;
        }

        @Override
        public InputConnection onCreateInputConnection(EditorInfo info) {
            // Niente suggerimenti né apprendimento: qui passano anche password
            info.inputType =
                    InputType.TYPE_CLASS_TEXT
                            | InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
                            | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
            info.imeOptions =
                    EditorInfo.IME_ACTION_NONE
                            | EditorInfo.IME_FLAG_NO_EXTRACT_UI
                            | EditorInfo.IME_FLAG_NO_FULLSCREEN
                            | EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING;
            return new Collegamento(this);
        }
    }

    /** Il testo parte subito: se la parola in composizione cambia si cancella e si riscrive. */
    private static final class Collegamento extends BaseInputConnection {
        private String composto = "";

        Collegamento(View vista) {
            super(vista, false);
        }

        private void sostituisci(String nuovo) {
            int uguali = 0;
            int limite = Math.min(composto.length(), nuovo.length());
            while (uguali < limite && composto.charAt(uguali) == nuovo.charAt(uguali)) {
                uguali++;
            }
            // Mai a metà di un carattere da due unità
            if (uguali > 0 && Character.isHighSurrogate(nuovo.charAt(uguali - 1))) {
                uguali--;
            }
            int via = composto.codePointCount(uguali, composto.length());
            if (via > 0) {
                cancella(via);
            }
            if (uguali < nuovo.length()) {
                testo(nuovo.substring(uguali));
            }
        }

        @Override
        public boolean setComposingText(CharSequence t, int cursore) {
            sostituisci(t.toString());
            composto = t.toString();
            return true;
        }

        @Override
        public boolean commitText(CharSequence t, int cursore) {
            sostituisci(t.toString());
            composto = "";
            return true;
        }

        @Override
        public boolean finishComposingText() {
            composto = "";
            return true;
        }

        @Override
        public boolean deleteSurroundingText(int prima, int dopo) {
            if (prima > 0) {
                cancella(prima);
            }
            return true;
        }

        @Override
        public boolean deleteSurroundingTextInCodePoints(int prima, int dopo) {
            return deleteSurroundingText(prima, dopo);
        }

        @Override
        public boolean performEditorAction(int azione) {
            testo("\n");
            return true;
        }

        @Override
        public boolean sendKeyEvent(KeyEvent e) {
            if (e.getAction() != KeyEvent.ACTION_DOWN) {
                return true;
            }
            int c = e.getUnicodeChar();
            if (e.getKeyCode() == KeyEvent.KEYCODE_DEL) {
                cancella(1);
            } else if (e.getKeyCode() == KeyEvent.KEYCODE_ENTER) {
                testo("\n");
            } else if (c != 0 && (c & KeyCharacterMap.COMBINING_ACCENT) == 0) {
                testo(new String(Character.toChars(c)));
            }
            return true;
        }
    }
}
