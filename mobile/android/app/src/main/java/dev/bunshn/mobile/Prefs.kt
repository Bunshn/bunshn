package dev.bunshn.mobile

import android.content.Context
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Density
import kotlin.reflect.KProperty

/** The user's settings: Compose state that is also kept on the phone. */
class Prefs(context: Context) {
    private val store = context.getSharedPreferences("prefs", Context.MODE_PRIVATE)

    private inner class Saved<T : Any>(private val key: String, default: T) {
        private var state by mutableStateOf(
            @Suppress("UNCHECKED_CAST")
            (store.all[key]?.takeIf { it::class == default::class } as T? ?: default)
        )

        operator fun getValue(owner: Any?, property: KProperty<*>): T = state

        operator fun setValue(owner: Any?, property: KProperty<*>, value: T) {
            state = value
            val edit = store.edit()
            when (value) {
                is Boolean -> edit.putBoolean(key, value)
                is Int -> edit.putInt(key, value)
                is Float -> edit.putFloat(key, value)
                else -> edit.putString(key, value.toString())
            }
            edit.apply()
        }
    }

    /** "system", "dark" or "light". */
    var theme by Saved("theme", "system")

    /** Index into `Accents`. */
    var accent by Saved("accent", 0)

    /** Text: "default" (the phone's), "inter", "serif" or "mono". */
    var font by Saved("font", "default")

    /** Code blocks, tool rows and commands: "jetbrains" or "system". */
    var codeFont by Saved("codeFont", "jetbrains")

    /** Multiplies the phone's own text size. */
    var textScale by Saved("textScale", 1f)

    /** Read each finished reply aloud. */
    var readAloud by Saved("readAloud", true)

    /** A chat opens with the mic, not the text box. */
    var voiceFirst by Saved("voiceFirst", true)

    /** Send what was dictated without showing it first. */
    var sendDictation by Saved("sendDictation", false)

    /** The mic to record with when it is there: "auto", "phone", "wired" or "bluetooth". */
    var mic by Saved("mic", "auto")

    /** Show tool calls and what the agent writes between them, not only its answers. */
    var showWork by Saved("showWork", true)
}

/** Name, colour on the dark theme, colour on the light theme (Bunshn orange, then Catppuccin). */
val Accents = listOf(
    Triple("Orange", Color(0xFFFF5F3A), Color(0xFFE64A25)),
    Triple("Blue", Color(0xFF89B4FA), Color(0xFF1E66F5)),
    Triple("Green", Color(0xFFA6E3A1), Color(0xFF40A02B)),
    Triple("Mauve", Color(0xFFCBA6F7), Color(0xFF8839EF)),
    Triple("Pink", Color(0xFFF5C2E7), Color(0xFFEA76CB)),
    Triple("Teal", Color(0xFF94E2D5), Color(0xFF179299)),
)

// Catppuccin Mocha and Latte, as on the desktop.
private fun mocha(accent: Color) = darkColorScheme(
    primary = accent,
    onPrimary = Color(0xFF11111B),
    background = Color(0xFF1E1E2E),
    onBackground = Color(0xFFCDD6F4),
    surface = Color(0xFF1E1E2E),
    onSurface = Color(0xFFCDD6F4),
    surfaceVariant = Color(0xFF313244),
    onSurfaceVariant = Color(0xFFA6ADC8),
    surfaceContainer = Color(0xFF181825),
    surfaceContainerHigh = Color(0xFF313244),
    secondaryContainer = Color(0xFF45475A),
    onSecondaryContainer = Color(0xFFCDD6F4),
    outline = Color(0xFF45475A),
    error = Color(0xFFF38BA8),
    // "Working" and "connected".
    tertiary = Color(0xFFF9E2AF),
    secondary = Color(0xFFA6E3A1),
)

private fun latte(accent: Color) = lightColorScheme(
    primary = accent,
    onPrimary = Color(0xFFEFF1F5),
    background = Color(0xFFEFF1F5),
    onBackground = Color(0xFF4C4F69),
    surface = Color(0xFFEFF1F5),
    onSurface = Color(0xFF4C4F69),
    surfaceVariant = Color(0xFFDCE0E8),
    onSurfaceVariant = Color(0xFF6C6F85),
    surfaceContainer = Color(0xFFE6E9EF),
    surfaceContainerHigh = Color(0xFFDCE0E8),
    secondaryContainer = Color(0xFFCCD0DA),
    onSecondaryContainer = Color(0xFF4C4F69),
    outline = Color(0xFFBCC0CC),
    error = Color(0xFFD20F39),
    tertiary = Color(0xFFDF8E1D),
    secondary = Color(0xFF40A02B),
)

@Composable
fun Prefs.isDark() = when (theme) {
    "dark" -> true
    "light" -> false
    else -> isSystemInDarkTheme()
}

@Composable
fun Prefs.colours(): ColorScheme {
    val (_, dark, light) = Accents[accent.coerceIn(Accents.indices)]
    return if (isDark()) mocha(dark) else latte(light)
}

// Bundled, as on the desktop (OFL; licences in assets/licences).
private val Inter = FontFamily(
    Font(R.font.inter_regular, FontWeight.Normal),
    Font(R.font.inter_medium, FontWeight.Medium),
    Font(R.font.inter_semibold, FontWeight.SemiBold),
)
private val JetBrainsMono = FontFamily(
    Font(R.font.jetbrainsmono_regular, FontWeight.Normal),
    Font(R.font.jetbrainsmono_semibold, FontWeight.SemiBold),
)

/** The font of code: code blocks in replies, tool rows and commands to approve. */
val LocalCodeFont = staticCompositionLocalOf<FontFamily> { FontFamily.Monospace }

/** The app's look from the settings: colours, font family and text size. */
@Composable
fun BunshnTheme(prefs: Prefs, content: @Composable () -> Unit) {
    val family = when (prefs.font) {
        "inter" -> Inter
        "serif" -> FontFamily.Serif
        "mono" -> FontFamily.Monospace
        else -> FontFamily.Default
    }
    val t = Typography()
    val type = Typography(
        t.displayLarge.copy(fontFamily = family), t.displayMedium.copy(fontFamily = family),
        t.displaySmall.copy(fontFamily = family), t.headlineLarge.copy(fontFamily = family),
        t.headlineMedium.copy(fontFamily = family), t.headlineSmall.copy(fontFamily = family),
        t.titleLarge.copy(fontFamily = family), t.titleMedium.copy(fontFamily = family),
        t.titleSmall.copy(fontFamily = family), t.bodyLarge.copy(fontFamily = family),
        t.bodyMedium.copy(fontFamily = family), t.bodySmall.copy(fontFamily = family),
        t.labelLarge.copy(fontFamily = family), t.labelMedium.copy(fontFamily = family),
        t.labelSmall.copy(fontFamily = family),
    )
    val density = LocalDensity.current
    CompositionLocalProvider(
        LocalDensity provides Density(density.density, density.fontScale * prefs.textScale),
        LocalCodeFont provides if (prefs.codeFont == "system") FontFamily.Monospace else JetBrainsMono,
    ) {
        MaterialTheme(colorScheme = prefs.colours(), typography = type, content = content)
    }
}
