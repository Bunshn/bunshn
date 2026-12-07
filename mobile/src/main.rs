// Phones load the app as a library and desktops run it as a program, so Cargo needs this stub.
fn main() {
    bunshn_mobile::app::app_main()
}
