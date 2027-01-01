package dev.bunshn.mobile

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.bunshn_mobile_core.Attached

private val TILE = 68.dp
private val CORNER = RoundedCornerShape(12.dp)

/** Where a message gets its files from. */
@Composable
fun AttachSheet(picker: Picker, onClose: () -> Unit) = Sheet(onClose) { close ->
    val line = @Composable { icon: Int, text: String, go: () -> Unit ->
        SheetLine(icon, text) {
            go()
            close()
        }
    }
    line(R.drawable.camera, "Take a photo", picker::camera)
    line(R.drawable.image, "Photos", picker::photos)
    line(R.drawable.file_text, "Files", picker::files)
    Text(
        "Up to 10. Photos are made smaller. Tap one to change that.", Modifier.padding(vertical = 14.dp),
        color = MaterialTheme.colorScheme.onSurfaceVariant, fontSize = 13.sp, lineHeight = 17.sp,
    )
}

/** The files that go with the next message, in a line that scrolls sideways. `copying`: one more is
 * being read. */
@Composable
fun Files(app: App, files: List<Attached>, copying: Boolean, modifier: Modifier = Modifier) {
    if (files.isEmpty() && !copying) return
    var photo by remember { mutableStateOf<String?>(null) }
    Row(modifier.horizontalScroll(rememberScrollState()), Arrangement.spacedBy(4.dp)) {
        for (file in files) Box {
            val tap = when {
                file.failed -> ({ app.core.attachAgain(file.id) })
                file.photo != null -> ({ photo = file.id })
                else -> null
            }
            val what = listOf(file.name, file.line, if (file.failed) "Tap to try again" else "").filter { it.isNotEmpty() }
            Surface(
                // The x hangs over the corner.
                Modifier.padding(top = 7.dp, end = 7.dp).clip(CORNER)
                    .then(if (tap != null) Modifier.clickable(role = Role.Button, onClick = tap) else Modifier)
                    .semantics(true) { contentDescription = what.joinToString(", ") },
                CORNER, MaterialTheme.colorScheme.surfaceContainer,
                border = BorderStroke(1.dp, with(MaterialTheme.colorScheme) { if (file.failed) error else outline }),
            ) { Tile(app, file) }
            Remove(file.name, Modifier.align(Alignment.TopEnd)) { app.core.detach(file.id) }
        }
        if (copying) Box(Modifier.padding(top = 7.dp).size(TILE), Alignment.Center) { Spinner(20.dp) }
    }
    val open = files.find { it.id == photo }
    if (open != null) SizeSheet(app, open) { photo = null }
}

@Composable
private fun Tile(app: App, file: Attached) {
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val bar = @Composable { modifier: Modifier ->
        LinearProgressIndicator(
            { file.part }, modifier.fillMaxWidth().height(3.dp), MaterialTheme.colorScheme.primary,
            MaterialTheme.colorScheme.outlineVariant, gapSize = 0.dp, drawStopIndicator = {},
        )
    }
    val going = file.line.isNotEmpty() && !file.failed
    val (picture, failed) = if (file.picture) image(app, source(file), 400) else null to ""
    if (file.picture && failed == null) Box(Modifier.size(TILE)) {
        if (picture != null) Image(picture.asImageBitmap(), null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
        if (going) bar(Modifier.align(Alignment.BottomCenter).padding(6.dp))
    } else Column(
        Modifier.width(150.dp).heightIn(min = TILE).padding(horizontal = 10.dp, vertical = 8.dp),
        Arrangement.spacedBy(5.dp, Alignment.CenterVertically),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
            Icon(painterResource(R.drawable.file_text), null, Modifier.size(16.dp), tint = muted)
            Text(file.name, fontSize = 14.5.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        if (file.line.isNotEmpty()) Text(
            file.line, color = if (file.failed) MaterialTheme.colorScheme.error else muted, fontSize = 12.sp,
            lineHeight = 15.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        if (going) bar(Modifier)
    }
}

@Composable
private fun Remove(name: String, modifier: Modifier, onClick: () -> Unit) = Box(
    modifier.size(32.dp).clickable(null, null, onClickLabel = "Remove $name", role = Role.Button, onClick = onClick)
        .semantics { contentDescription = "Remove $name" },
    Alignment.TopEnd,
) {
    val colours = MaterialTheme.colorScheme
    Surface(Modifier.size(20.dp), CircleShape, colours.surfaceContainerHigh, border = BorderStroke(1.dp, colours.outline)) {
        Icon(painterResource(R.drawable.x), null, Modifier.padding(4.dp))
    }
}

/** A photo that was picked here goes smaller, or as it is. */
@Composable
private fun SizeSheet(app: App, file: Attached, onClose: () -> Unit) = Sheet(onClose) { close ->
    val size = file.photo ?: return@Sheet
    var original by remember { mutableStateOf(size.original) }
    val colours = MaterialTheme.colorScheme
    val (picture, _) = image(app, source(file), 1200)
    Box(Modifier.fillMaxWidth().padding(bottom = 12.dp).heightIn(min = 120.dp, max = 260.dp), Alignment.Center) {
        if (picture != null) Image(
            picture.asImageBitmap(), file.name, Modifier.heightIn(max = 260.dp).clip(CORNER), contentScale = ContentScale.Fit,
        )
    }
    Pickable("Smaller", !original, size.smallerIs) { original = false }
    HorizontalDivider(color = colours.outlineVariant)
    if (size.originalIs.isNotEmpty()) {
        Pickable("Original", original, size.originalIs) { original = true }
        HorizontalDivider(color = colours.outlineVariant)
    }
    Text(
        if (size.originalIs.isEmpty()) "The original is too big to send." else "Only for this photo.",
        Modifier.padding(vertical = 14.dp), color = colours.onSurfaceVariant, fontSize = 13.sp, lineHeight = 17.sp,
    )
    Primary("Done", true) {
        app.core.pickSize(file.id, original)
        close()
    }
}

/** The files of a sent message: pictures as pictures, the others by name. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun SentFiles(app: App, files: List<Attached>) {
    if (files.isEmpty()) return
    val (pictures, others) = files.partition { it.picture }
    val named = @Composable { file: Attached ->
        Row(
            Modifier.padding(horizontal = 6.dp, vertical = 3.dp), Arrangement.spacedBy(6.dp), Alignment.CenterVertically,
        ) {
            Icon(painterResource(R.drawable.file_text), null, Modifier.size(16.dp), MaterialTheme.colorScheme.onSurfaceVariant)
            Text(file.name, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyMedium)
        }
    }
    Column(Modifier.padding(8.dp)) {
        FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            for (file in pictures) {
                val (picture, failed) = image(app, source(file), if (pictures.size == 1) 900 else 400)
                val shape = Modifier.clip(RoundedCornerShape(10.dp))
                val tap = Modifier.clickable(onClickLabel = "Open") { Peek.image = source(file) }
                when {
                    failed != null -> named(file)
                    pictures.size > 1 -> Box(shape.size(106.dp).then(tap), Alignment.Center) {
                        if (picture == null) Spinner()
                        else Image(picture.asImageBitmap(), file.name, Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
                    }

                    picture == null -> Box(shape.size(220.dp, 138.dp), Alignment.Center) { Spinner() }
                    else -> Image(
                        picture.asImageBitmap(), file.name, shape.widthIn(max = 220.dp).heightIn(max = 280.dp).then(tap),
                        contentScale = ContentScale.Fit,
                    )
                }
            }
        }
        others.forEach { named(it) }
    }
}
