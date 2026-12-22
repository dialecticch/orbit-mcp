### Setup on a slow connection
- First setup now finishes on a slow or rate-limited network connection. The wallet balance check keeps what it already read, asks again only for what is missing, and asks for less at a time after a refusal.
- A balance that still can't be read is named as not read (`balance_observation.missing`). It is never shown as zero.
