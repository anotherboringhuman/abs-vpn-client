package top.absvpn.client

import android.annotation.SuppressLint
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.view.View
import android.webkit.JavascriptInterface
import android.webkit.WebView
import androidx.activity.OnBackPressedCallback
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat

class MainActivity : TauriActivity() {
  /** Отступы системных панелей в CSS-пикселях: сверху, справа, снизу, слева. */
  @Volatile private var insets = "{\"top\":0,\"right\":0,\"bottom\":0,\"left\":0,\"keyboard\":0}"

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    // «Назад» на главной сворачивает приложение, а не закрывает. Обработчик добавлен раньше
    // обработчика Tauri, поэтому срабатывает, только когда WebView некуда идти назад.
    onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
      override fun handleOnBackPressed() {
        moveTaskToBack(true)
      }
    })
    super.onCreate(savedInstanceState)
    // Система помнит запрет и после пересоздания окна, а страница открывается заново, без ключа.
    showInRecents(true)
  }

  /** Снимок окна в списке недавних. Выключается, только пока на экране «Ключ» виден ключ (Android 13+). */
  private fun showInRecents(show: Boolean) {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) setRecentsScreenshotEnabled(show)
  }

  // Мост для интерфейса (src/platform.ts → window.AbsAndroid). Только показ: отступы,
  // цвет значков в строке состояния, снимок в списке недавних и переход в системные настройки VPN.
  @SuppressLint("JavascriptInterface")
  override fun onWebViewCreate(webView: WebView) {
    super.onWebViewCreate(webView)
    webView.addJavascriptInterface(Bridge(webView), "AbsAndroid")

    val content = findViewById<View>(android.R.id.content)
    ViewCompat.setOnApplyWindowInsetsListener(content) { view, windowInsets ->
      val bars = windowInsets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout())
      val density = resources.displayMetrics.density
      fun css(px: Int) = Math.round(px / density)
      val keyboard = windowInsets.getInsets(WindowInsetsCompat.Type.ime()).bottom
      insets = "{\"top\":${css(bars.top)},\"right\":${css(bars.right)},\"bottom\":${css(bars.bottom)},\"left\":${css(bars.left)},\"keyboard\":${css(keyboard)}}"
      webView.evaluateJavascript("window.dispatchEvent(new Event('abs-insets'))", null)
      ViewCompat.onApplyWindowInsets(view, windowInsets)
    }
    ViewCompat.requestApplyInsets(content)
  }

  private inner class Bridge(private val webView: WebView) {
    @JavascriptInterface
    fun insets(): String = this@MainActivity.insets

    @JavascriptInterface
    fun setLightBars(light: Boolean) {
      runOnUiThread {
        val controller = WindowCompat.getInsetsController(window, window.decorView)
        controller.isAppearanceLightStatusBars = light
        controller.isAppearanceLightNavigationBars = light
      }
    }

    @JavascriptInterface
    fun setKeyOnScreen(shown: Boolean) {
      runOnUiThread { showInRecents(!shown) }
    }

    @JavascriptInterface
    fun openVpnSettings() {
      runOnUiThread {
        try {
          startActivity(Intent(Settings.ACTION_VPN_SETTINGS))
        } catch (e: Exception) {
          startActivity(Intent(Settings.ACTION_WIRELESS_SETTINGS))
        }
      }
    }
  }
}
