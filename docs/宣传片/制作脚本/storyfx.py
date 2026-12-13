"""Story effects synchronized to the existing subtitle cues."""
import canvas as c
import flightpath as route


def bay_state(t, length, world):
    cue = 15. if length == 55 else 60.
    local = t-cue
    blend = c.ez((local+.91)/.81)*(1.-c.ez((local-2.99)/1.95))
    door_x = route.poses(cue+3.18, length)[0][0]-world[0]
    return blend, door_x, c.ez((local-.87)/1.67), local
