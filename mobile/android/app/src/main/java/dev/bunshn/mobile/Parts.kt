package dev.bunshn.mobile

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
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
