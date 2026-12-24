### Setup

- Preparing the first setup is quicker on a free network connection. Orbit checks the setup on its own copy of the network first; when the connection refuses or drops some of that copy's reads, Orbit now asks again by itself.
- When the copy stops while it starts, Orbit notices within seconds instead of waiting two minutes.
- A check the network interrupted runs once more, from the beginning. A setup that would really fail is still refused, and a first setup isn't handed over for signing without a finished check.
