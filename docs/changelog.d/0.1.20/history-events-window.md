### History

- `get_history` with `view="events"` lists every event whose own time is in the window, also when Orbit took no reading around it (the computer was off). Before, events between the start of the window and the first reading in it were left out, and a window without any reading returned events from any date. An event stored without a time is still placed by the readings around it.
