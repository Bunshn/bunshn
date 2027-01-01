package dev.bunshn.mobile

import android.content.Context
import android.os.SystemClock
import android.text.format.DateFormat
import android.text.format.DateUtils
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameMillis
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import uniffi.bunshn_mobile_core.ComputerInfo
import uniffi.bunshn_mobile_core.Link

/** An agent is working. It turns 10 times a second: a spinner that moves in every frame (60 a second)
 * warms the phone. All of them turn in the same frame. */
@Composable
fun Spinner(size: Dp = 15.dp) {
    val colour = MaterialTheme.colorScheme.primary
    var turn by remember { mutableFloatStateOf(0f) }
    LaunchedEffect(Unit) {
        // 0 while the phone's animations are removed: the arc then stands still.
        val motion = coroutineContext[MotionDurationScale]
        while (true) {
            // Waits while the app is not on screen.
            withFrameMillis { if (motion?.scaleFactor != 0f) turn = it / STEP % 12 * 30f }
            delay(STEP - SystemClock.uptimeMillis() % STEP)
        }
    }
    Canvas(Modifier.semantics { contentDescription = "Working" }.size(size)) {
        val line = 2.dp.toPx()
        // `turn` is read here, so a step draws again and composes nothing.
        drawArc(
            colour, turn, 270f, useCenter = false, topLeft = Offset(line / 2, line / 2),
            size = Size(this.size.width - line, this.size.height - line), style = Stroke(line, cap = StrokeCap.Round),
        )
    }
}

private const val STEP = 100L

/** An agent waits for the user. */
@Composable
fun Dot() = Box(
    Modifier.semantics { contentDescription = "Needs you" }.size(9.dp)
        .background(MaterialTheme.colorScheme.tertiary, CircleShape),
)

/** Threads under this one wait for the user, `count` of them. */
@Composable
fun Ring(count: UInt, number: Boolean = true) {
    val amber = MaterialTheme.colorScheme.tertiary
    Row(
        Modifier.clearAndSetSemantics { contentDescription = "$count under it need you" },
        Arrangement.spacedBy(6.dp), Alignment.CenterVertically,
    ) {
        if (number) Text("$count", color = amber, style = MaterialTheme.typography.bodySmall, fontWeight = FontWeight.Medium)
        Box(Modifier.size(if (number) 11.dp else 12.dp).border(2.dp, amber, CircleShape))
    }
}

/** Something is not as it should be; `act` is what to do about it. */
@Composable
fun Note(
    icon: Int, text: String, tint: Color = MaterialTheme.colorScheme.onSurfaceVariant, under: String = "",
    modifier: Modifier = Modifier,
    words: Color = Color.Unspecified,
    act: @Composable () -> Unit = {},
) = Surface(
    modifier.fillMaxWidth(), RoundedCornerShape(14.dp), MaterialTheme.colorScheme.surfaceContainer,
    border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
) {
    Row(
        Modifier.heightIn(min = 44.dp).padding(horizontal = 14.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(painterResource(icon), null, Modifier.size(20.dp), tint = tint)
        Column(Modifier.weight(1f).padding(vertical = 11.dp)) {
            Text(text, color = words, style = MaterialTheme.typography.bodyMedium)
            if (under.isNotEmpty()) Text(
                under, color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodySmall,
            )
        }
        act()
    }
}

/** Something did not work. */
@Composable
fun ErrorNote(why: String) {
    if (why.isNotEmpty()) Note(R.drawable.circle_alert, why, MaterialTheme.colorScheme.error)
}

/** What is wrong with a computer, if anything. */
fun ComputerInfo.wrong(offline: String? = "Offline") = when (link) {
    is Link.Offline -> offline
    Link.OldApp -> "Has a newer Bunshn: update this app"
    Link.OldComputer -> "Update Bunshn on it"
    Link.Unknown -> "No longer knows this phone: pair it again"
    Link.Other -> "Another Bunshn answers at its address"
    else -> null
}

/** Under the name of a computer: its address, and what is wrong with it. */
fun ComputerInfo.hint(offline: String? = "Offline") =
    listOfNotNull(address.takeIf { it != name }, wrong(offline)).joinToString("\n")

/** The computer cannot be asked, and how old what is shown is. */
@Composable
private fun Away(app: App, what: String, tint: Color = MaterialTheme.colorScheme.onSurfaceVariant, words: Color = Color.Unspecified) {
    val context = LocalContext.current
    val saved = app.core.savedAt()?.let { "Saved on this phone ${clock(context, it)}" }
    Note(R.drawable.cloud_off, what, tint, under = saved ?: "", words = words)
}

/** "at 12:58", or "on Dec 3 at 12:58". */
fun clock(context: Context, at: Long): String {
    val time = DateFormat.getTimeFormat(context).format(at)
    val day = if (DateUtils.isToday(at)) "" else "on ${DateUtils.formatDateTime(context, at, DateUtils.FORMAT_ABBREV_MONTH)} "
    return "${day}at $time"
}

/** What is wrong with the connection, if anything. */
@Composable
fun LinkNote(app: App, link: Link) {
    when (link) {
        is Link.Offline -> MaterialTheme.colorScheme.tertiary.let { amber ->
            Away(app, "No connection to ${app.computerName()}. Trying again.", amber, amber)
        }
        Link.Connecting -> {
            // Most often it is there in a moment.
            var late by remember { mutableStateOf(false) }
            LaunchedEffect(Unit) {
                delay(2000)
                late = true
            }
            if (late) Away(app, "Connecting to ${app.computerName()}…")
        }

        Link.OldApp -> {
            val update = app.update
            val idle = update.step == AppUpdate.Step.IDLE
            Note(R.drawable.smartphone, if (idle) "Your computer has a newer Bunshn" else update.line()) {
                if (idle) Primary("Update", true) { update.tooOld() } else update.Button()
            }
        }

        Link.OldComputer -> Note(R.drawable.laptop, "Update Bunshn on your computer")
        Link.Unknown -> Note(R.drawable.smartphone, "Your computer no longer knows this phone") {
            Primary("Pair again", true) { app.addComputer() }
        }

        // On another network this passes. With a new certificate, the computer has to be paired again.
        Link.Other -> Note(R.drawable.cloud_off, "Another Bunshn answers at your computer's address") {
            Primary("Pair again", true) { app.addComputer() }
        }

        else -> {}
    }
}

val BUTTON = 38.dp
val BOX = RoundedCornerShape(10.dp)
val PADDING = PaddingValues(horizontal = 13.dp)

@Composable
fun Primary(text: String, enabled: Boolean, onClick: () -> Unit) =
    Button(onClick, Modifier.height(BUTTON), enabled, BOX, contentPadding = PADDING) { Text(text) }

/** What else can be done. */
@Composable
fun Secondary(text: String, enabled: Boolean, icon: Int? = null, after: Int? = null, onClick: () -> Unit) = FilledTonalButton(
    onClick, Modifier.height(BUTTON), enabled, BOX, border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
    contentPadding = PADDING,
) {
    if (icon != null) Icon(painterResource(icon), null, Modifier.padding(end = 8.dp).size(16.dp))
    Text(text)
    if (after != null) Icon(painterResource(after), null, Modifier.padding(start = 6.dp).size(14.dp))
}

/** A sheet from the bottom of the screen; its content can close it. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun Sheet(onClose: () -> Unit, content: @Composable ColumnScope.(close: () -> Unit) -> Unit) {
    val colours = MaterialTheme.colorScheme
    val state = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val scope = rememberCoroutineScope()
    // A sheet has a window of its own, with the phone's text size and not the app's.
    val density = LocalDensity.current
    ModalBottomSheet(
        onClose, Modifier.statusBarsPadding(), state, shape = RoundedCornerShape(topStart = 22.dp, topEnd = 22.dp),
        containerColor = colours.surfaceContainer, contentColor = colours.onSurface,
        dragHandle = {
            Box(Modifier.padding(top = 10.dp, bottom = 14.dp).size(36.dp, 4.dp).background(colours.outline, CircleShape))
        },
    ) {
        CompositionLocalProvider(LocalDensity provides density) {
            Column(Modifier.padding(start = 16.dp, end = 16.dp, bottom = 16.dp)) {
                content { scope.launch { state.hide() }.invokeOnCompletion { onClose() } }
            }
        }
    }
}

/** A line to choose from in a sheet. */
@Composable
fun Pickable(
    name: String, on: Boolean, hint: String = "", tail: @Composable () -> Unit = {}, onPick: () -> Unit,
) {
    val colours = MaterialTheme.colorScheme
    Row(
        Modifier.fillMaxWidth().selectable(on, role = Role.RadioButton, onClick = onPick).heightIn(min = 46.dp),
        Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f).padding(vertical = if (hint.isEmpty()) 0.dp else 6.dp)) {
            Text(name, maxLines = 2, overflow = TextOverflow.Ellipsis)
            if (hint.isNotEmpty()) Text(hint, color = colours.onSurfaceVariant, fontSize = 13.sp, lineHeight = 17.sp)
        }
        if (on) Icon(painterResource(R.drawable.check), null, Modifier.size(20.dp), tint = colours.primary)
        tail()
    }
}

/** The line that pairs one more computer. */
@Composable
fun AddComputer(onClick: () -> Unit) = Row(
    Modifier.fillMaxWidth().clickable(role = Role.Button, onClick = onClick).heightIn(min = 46.dp),
    Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
) {
    Icon(painterResource(R.drawable.plus), null, Modifier.size(20.dp))
    Text("Add computer")
}

/** A small text field. A `secret` is not shown, and the keyboard learns nothing from it. */
@Composable
fun Field(
    text: String, onText: (String) -> Unit, hint: String, modifier: Modifier = Modifier, secret: Boolean = false,
    caret: (String) -> Int = { it.length },
) = Typing(
    text, onText, hint, modifier,
    Modifier.border(1.dp, MaterialTheme.colorScheme.outline, RoundedCornerShape(8.dp)).heightIn(min = 38.dp)
        .padding(horizontal = 10.dp, vertical = 7.dp),
    14.5.sp, Alignment.CenterStart, if (secret) 1 else Int.MAX_VALUE, secret, caret = caret,
)

/** A text field with nothing around it but `box`. */
@Composable
fun Typing(
    text: String, onText: (String) -> Unit, hint: String, modifier: Modifier, box: Modifier,
    size: TextUnit = 16.sp, at: Alignment = Alignment.TopStart, maxLines: Int = Int.MAX_VALUE,
    secret: Boolean = false, onCursor: (Int) -> Unit = {}, caret: (String) -> Int = { it.length },
) {
    val colours = MaterialTheme.colorScheme
    val style = MaterialTheme.typography.bodyLarge.copy(fontSize = size, color = colours.onSurface)
    // The cursor starts behind the text, also when that comes from elsewhere, unless `caret` knows
    // better.
    val fresh = TextFieldValue(text, TextRange(caret(text)))
    var typed by remember { mutableStateOf(fresh) }
    BasicTextField(
        if (typed.text == text) typed else fresh,
        {
            typed = it
            onCursor(it.selection.end)
            if (it.text != text) onText(it.text)
        },
        modifier, textStyle = style, cursorBrush = SolidColor(colours.primary), maxLines = maxLines,
        keyboardOptions = if (secret) KeyboardOptions(autoCorrectEnabled = false, keyboardType = KeyboardType.Password)
        else KeyboardOptions(KeyboardCapitalization.Sentences),
        visualTransformation = if (secret) PasswordVisualTransformation() else VisualTransformation.None,
    ) { field ->
        Box(box, contentAlignment = at) {
            if (text.isEmpty()) Text(hint, color = colours.onSurfaceVariant, style = style)
            field()
        }
    }
}

/** What can be done with something that is held. `items` draws each with the function it gets. */
@Composable
fun HoldMenu(
    online: Boolean, onClose: () -> Unit, offset: DpOffset = DpOffset.Zero,
    items: @Composable (item: @Composable (icon: Int, text: String, act: () -> Unit) -> Unit) -> Unit,
) {
    val colours = MaterialTheme.colorScheme
    // A menu has a window of its own, with the phone's text size and not the app's.
    val density = LocalDensity.current
    DropdownMenu(
        true, onClose, Modifier.width(190.dp), offset, shape = RoundedCornerShape(14.dp),
        containerColor = colours.surfaceContainer, border = BorderStroke(1.dp, colours.outlineVariant),
    ) {
        CompositionLocalProvider(LocalDensity provides density) {
            items { icon, text, act ->
                DropdownMenuItem(
                    { Text(text, style = MaterialTheme.typography.bodyLarge) },
                    {
                        onClose()
                        act()
                    },
                    leadingIcon = { Icon(painterResource(icon), null, Modifier.size(18.dp)) }, enabled = online,
                )
            }
        }
    }
}

/** While `something` is begun on screen, no update restarts the app by itself. */
@Composable
fun Holds(something: Boolean) {
    if (!something) return
    val app = LocalContext.current.applicationContext as App
    DisposableEffect(Unit) {
        app.holds++
        onDispose {
            app.holds--
            app.update.later()
        }
    }
}
