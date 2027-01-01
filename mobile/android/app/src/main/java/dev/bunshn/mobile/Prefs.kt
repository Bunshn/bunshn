package dev.bunshn.mobile

import android.content.Context
import android.content.res.Configuration
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.ColorScheme
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Shapes
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import uniffi.bunshn_mobile_core.Detail
import uniffi.bunshn_mobile_core.brandPalette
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

    /** "ai", "sumi" or "catppuccin": the brand's palettes, as on the desktop. */
    var palette by Saved("palette", "ai")

    /** Text: "inter" (the brand's), "default" (the phone's), "serif" or "mono". */
    var font by Saved("font", "inter")

    /** Code blocks, tool rows and commands: "jetbrains" or "system". */
    var codeFont by Saved("codeFont", "jetbrains")

    /** The font of agent replies: "noto" or "app", which follows `font`. */
    var replyFont by Saved("replyFont", "noto")

    /** Multiplies the phone's own text size. */
    var textScale by Saved("textScale", 1f)

    /** Read each finished reply aloud. The computer needs a voice for it (`App.readAloud`). */
    var readAloud by Saved("readAloud", false)

    /** A chat opens with the mic, not the text box. */
    var voiceFirst by Saved("voiceFirst", true)

    /** How dictated text is rewritten: "verbatim", "clean", "prompt", "concise" or "custom". */
    var polish by Saved("polish", "clean")

    /** The instruction of the "custom" rewrite. */
    var polishCustom by Saved("polishCustom", "")

    /** Send what was dictated without showing it first. */
    var sendDictation by Saved("sendDictation", true)

    /** Notify when a turn ends. "Needs your approval" always notifies. */
    /** What notifications were last measured for. */
    var noteSize by Saved("noteSize", "")
    var notifyFinished by Saved("notifyFinished", true)

    /** The widget names the threads, not only how many there are. */
    var widgetTitles by Saved("widgetTitles", true)

    /** The mic to record with when it is there: "auto", "phone", "wired" or "bluetooth". */
    var mic by Saved("mic", "auto")

    /** How much of the agent's work the chat shows: "all", "summarised" or "minimal". */
    var detail by Saved("detail", "minimal")

    /** Open at once what the agent of the open chat shows, not only say so. */
    var openShown by Saved("openShown", false)

    /** The switch that `detail` took the place of. */
    private var showWork by Saved("showWork", false)

    /** Download and install new versions of the app without being asked. */
    var autoUpdate by Saved("autoUpdate", true)

    /** The thread list: "none" (one list) or "projects". */
    var group by Saved("group", "none")

    init {
        // Sumi took the place of the neutral greys.
        if (palette == "neutral") palette = "sumi"
        if (showWork) {
            detail = "all"
            showWork = false
        }
    }
}

/** `detail` as the core has it. */
fun Prefs.shows() = when (detail) {
    "all" -> Detail.SHOW_ALL
    "summarised" -> Detail.SUMMARISED
    else -> Detail.MINIMAL
}

@Composable
fun Prefs.isDark() = when (theme) {
    "dark" -> true
    "light" -> false
    else -> isSystemInDarkTheme()
}

/** The colours of a brand palette, by role. */
private fun brand(palette: String, dark: Boolean): (String) -> Color {
    val roles = brandPalette(palette, dark)
    return { Color(0xFF000000 or roles.getValue(it).toLong()) }
}

/** The colour of notifications, which are light or dark as Android is. */
fun Prefs.accent(night: Boolean) = brand(palette, night)("primary").toArgb()

/** The colours of what the app draws outside its window. */
fun Prefs.paints(context: Context): (String) -> Int {
    val night = context.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK
    val dark = theme == "dark" || theme != "light" && night == Configuration.UI_MODE_NIGHT_YES
    val colours = brand(palette, dark)
    return { colours(it).toArgb() }
}

@Composable
fun paint(palette: String, dark: Boolean) = remember(palette, dark) { brand(palette, dark) }

/** The brand palette picked in the settings, on Material's roles. */
@Composable
fun Prefs.colours(): ColorScheme {
    val dark = isDark()
    val name = palette
    return remember(dark, name) {
        val c = brand(name, dark)
        (if (dark) darkColorScheme() else lightColorScheme()).copy(
            primary = c("primary"),
            onPrimary = c("primary-fg"),
            background = c("background"),
            onBackground = c("foreground"),
            surface = c("background"),
            onSurface = c("foreground"),
            surfaceDim = c("sidebar"),
            surfaceVariant = c("message-surface"),
            onSurfaceVariant = c("muted-fg"),
            surfaceContainerLowest = c("code-bg"),
            surfaceContainerLow = c("card"),
            surfaceContainer = c("card"),
            surfaceContainerHigh = c("accent"),
            surfaceContainerHighest = c("accent"),
            secondaryContainer = c("accent"),
            onSecondaryContainer = c("foreground"),
            outline = c("input"),
            outlineVariant = c("border"),
            error = c("error"),
            // "Connected" and "working".
            secondary = c("success"),
            tertiary = c("warning"),
        )
    }
}

// Bundled, as on the desktop (OFL; licences in assets/licences).
private val Inter = FontFamily(
    Font(R.font.inter_regular, FontWeight.Normal),
    Font(R.font.inter_medium, FontWeight.Medium),
    Font(R.font.inter_semibold, FontWeight.SemiBold),
)
val NotoSerif = FontFamily(
    Font(R.font.noto_serif_regular, FontWeight.Normal),
    Font(R.font.noto_serif_italic, FontWeight.Normal, FontStyle.Italic),
    Font(R.font.noto_serif_semibold, FontWeight.SemiBold),
    Font(R.font.noto_serif_semibold_italic, FontWeight.SemiBold, FontStyle.Italic),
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
    val type = Typography().inFamily(family)
    val density = LocalDensity.current
    CompositionLocalProvider(
        LocalDensity provides Density(density.density, density.fontScale * prefs.textScale),
        LocalCodeFont provides if (prefs.codeFont == "system") FontFamily.Monospace else JetBrainsMono,
    ) {
        // The brand's radii.
        val shapes = Shapes(
            RoundedCornerShape(4.dp), RoundedCornerShape(6.dp), RoundedCornerShape(8.dp),
            RoundedCornerShape(12.dp), RoundedCornerShape(16.dp),
        )
        MaterialTheme(prefs.colours(), shapes, type, content)
    }
}

/** Every style in `family`. */
fun Typography.inFamily(family: FontFamily): Typography {
    fun TextStyle.set() = copy(fontFamily = family, letterSpacing = 0.sp)
    return Typography(
        displayLarge.set(), displayMedium.set(), displaySmall.set(),
        headlineLarge.set(), headlineMedium.set(), headlineSmall.set(),
        titleLarge.set(), titleMedium.set(), titleSmall.set(),
        bodyLarge.set(), bodyMedium.set(), bodySmall.set(),
        labelLarge.set(), labelMedium.set(), labelSmall.set(),
    )
}
