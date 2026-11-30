package org.goofyfiles.chat

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.view.View
import android.webkit.JavascriptInterface
import android.webkit.WebView
import android.net.Uri
import android.os.PowerManager
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import android.provider.Settings
import androidx.activity.OnBackPressedCallback
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import org.json.JSONObject

class MainActivity : TauriActivity() {
    companion object {
        /** Read by ChatService: no notifications while the app is on screen. */
        @Volatile var visible = false
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Keep the page clear of the system bars and the keyboard.
        val root = findViewById<View>(android.R.id.content)
        root.setBackgroundColor(0xFF191923.toInt())
        ViewCompat.setOnApplyWindowInsetsListener(root) { view, insets ->
            val bars = insets.getInsets(
                WindowInsetsCompat.Type.systemBars() or
                    WindowInsetsCompat.Type.displayCutout() or
                    WindowInsetsCompat.Type.ime()
            )
            view.setPadding(bars.left, bars.top, bars.right, bars.bottom)
            WindowInsetsCompat.CONSUMED
        }
        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1)
        }
    }

    /** The page, for answers to asynchronous bridge calls. */
    private var web: WebView? = null

    override fun onWebViewCreate(webView: WebView) {
        web = webView
        webView.settings.mediaPlaybackRequiresUserGesture = false
        webView.addJavascriptInterface(Bridge(), "GoofyNative")
        // Back on the first screen must not destroy the process and its service.
        webView.post {
            onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
                override fun handleOnBackPressed() {
                    if (webView.canGoBack()) webView.goBack() else moveTaskToBack(true)
                }
            })
        }
    }

    private val updater by lazy { Updater(this) }

    override fun onResume() {
        super.onResume()
        visible = true
        updater.resume()
    }

    override fun onPause() {
        visible = false
        super.onPause()
    }

    /** Without it Android delays notifications while the phone sleeps. Asked once. */
    private fun askBatteryExemption() {
        val prefs = getSharedPreferences("ui", MODE_PRIVATE)
        val power = getSystemService(PowerManager::class.java)
        if (prefs.getBoolean("askedBattery", false) || power.isIgnoringBatteryOptimizations(packageName)) return
        prefs.edit().putBoolean("askedBattery", true).apply()
        runCatching {
            startActivity(
                Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:$packageName"))
            )
        }
    }

    /** Called from the web page. */
    inner class Bridge {
        @JavascriptInterface
        fun start(server: String, token: String, userId: String) {
            getSharedPreferences(ChatService.PREFS, MODE_PRIVATE).edit()
                .putString("server", server)
                .putString("token", token)
                .putString("userId", userId)
                .apply()
            val intent = Intent(this@MainActivity, ChatService::class.java)
            runOnUiThread {
                startForegroundService(intent)
                askBatteryExemption()
            }
        }

        @JavascriptInterface
        fun call(active: Boolean, video: Boolean) {
            val intent = Intent(this@MainActivity, ChatService::class.java)
                .putExtra("call", active)
                .putExtra("video", video)
            runOnUiThread { startForegroundService(intent) }
        }

        /** Short haptic feedback (long press on a message, start of a camera video). */
        @JavascriptInterface
        fun vibrate(ms: Long) {
            val duration = ms.coerceIn(1L, 500L)
            runCatching {
                val vibrator = if (Build.VERSION.SDK_INT >= 31) {
                    getSystemService(VibratorManager::class.java)?.defaultVibrator
                } else {
                    @Suppress("DEPRECATION")
                    getSystemService(Vibrator::class.java)
                }
                if (vibrator == null || !vibrator.hasVibrator()) return@runCatching
                if (Build.VERSION.SDK_INT >= 26) {
                    vibrator.vibrate(VibrationEffect.createOneShot(duration, VibrationEffect.DEFAULT_AMPLITUDE))
                } else {
                    @Suppress("DEPRECATION")
                    vibrator.vibrate(duration)
                }
            }
        }

        /** Installed version name, e.g. "0.6.2". */
        @JavascriptInterface
        fun appVersion(): String =
            runCatching { packageManager.getPackageInfo(packageName, 0).versionName }.getOrNull() ?: ""

        /** Manual update check from the settings; answers `window.__goofyUpdateResult(status)`. */
        @JavascriptInterface
        fun checkUpdate() {
            updater.checkNow { status ->
                val script = "window.__goofyUpdateResult && window.__goofyUpdateResult(${JSONObject.quote(status)})"
                runOnUiThread { web?.evaluateJavascript(script, null) }
            }
        }

        @JavascriptInterface
        fun setConversations(json: String) {
            getSharedPreferences(ChatService.PREFS, MODE_PRIVATE).edit()
                .putString("conversations", json)
                .apply()
        }

        @JavascriptInterface
        fun stop() {
            getSharedPreferences(ChatService.PREFS, MODE_PRIVATE).edit().clear().apply()
            stopService(Intent(this@MainActivity, ChatService::class.java))
        }
    }
}
