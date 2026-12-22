package dev.bunshn.mobile

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import uniffi.bunshn_mobile_core.Link

/** An agent is working. */
@Composable
fun Spinner(size: Dp = 15.dp) = CircularProgressIndicator(
    Modifier.semantics { contentDescription = "Working" }.size(size), strokeWidth = 2.dp,
)

/** An agent waits for the user. */
@Composable
fun Dot() = Box(
    Modifier.semantics { contentDescription = "Needs you" }.size(9.dp)
        .background(MaterialTheme.colorScheme.tertiary, CircleShape),
)

/** Something is not as it should be. */
@Composable
fun Note(icon: Int, text: String) = Surface(
    Modifier.fillMaxWidth(), RoundedCornerShape(14.dp), MaterialTheme.colorScheme.surfaceContainer,
    border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
) {
    Row(
        Modifier.padding(horizontal = 14.dp, vertical = 11.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(painterResource(icon), null, Modifier.size(20.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
        Text(text, style = MaterialTheme.typography.bodyMedium)
    }
}

/** What is wrong with the connection, if anything. */
@Composable
fun LinkNote(link: Link) {
    if (link is Link.Offline) Note(R.drawable.cloud_off, "Offline: ${link.why}")
}

/** A small text field. */
@Composable
fun Field(text: String, onText: (String) -> Unit, hint: String, modifier: Modifier = Modifier) = Typing(
    text, onText, hint, modifier,
    Modifier.border(1.dp, MaterialTheme.colorScheme.outline, RoundedCornerShape(8.dp)).heightIn(min = 38.dp)
        .padding(horizontal = 10.dp, vertical = 7.dp),
    14.5.sp, Alignment.CenterStart,
)

/** A text field with nothing around it but `box`. */
@Composable
fun Typing(
    text: String, onText: (String) -> Unit, hint: String, modifier: Modifier, box: Modifier,
    size: TextUnit = 16.sp, at: Alignment = Alignment.TopStart, maxLines: Int = Int.MAX_VALUE,
) {
    val colours = MaterialTheme.colorScheme
    val style = MaterialTheme.typography.bodyLarge.copy(fontSize = size, color = colours.onSurface)
    // The cursor starts behind the text, also when that comes from elsewhere.
    val fresh = TextFieldValue(text, TextRange(text.length))
    var typed by remember { mutableStateOf(fresh) }
    BasicTextField(
        if (typed.text == text) typed else fresh,
        {
            typed = it
            if (it.text != text) onText(it.text)
        },
        modifier, textStyle = style, cursorBrush = SolidColor(colours.primary), maxLines = maxLines,
        keyboardOptions = KeyboardOptions(KeyboardCapitalization.Sentences),
    ) { field ->
        Box(box, contentAlignment = at) {
            if (text.isEmpty()) Text(hint, color = colours.onSurfaceVariant, style = style)
            field()
        }
    }
}
