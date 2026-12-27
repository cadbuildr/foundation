"""Flange with a ring of bolt holes: a 3D view of this library."""

from cadbuildr.foundation import show
import math

from cadbuildr.foundation import Circle, Extrusion, Hole, Part, Point, Sketch


class Flange(Part):
    def __init__(self, radius=50, thickness=12, bolts=6):
        sketch = Sketch(self.xy())
        self.add_operation(Extrusion(Circle(sketch.origin, radius), thickness))
        self.add_operation(Extrusion(Circle(sketch.origin, radius * 0.5), thickness * 3))
        self.add_operation(Hole(sketch.origin, radius * 0.3, thickness * 3))
        for i in range(bolts):
            angle = 2 * math.pi * i / bolts
            spot = Point(sketch, radius * 0.76 * math.cos(angle), radius * 0.76 * math.sin(angle))
            self.add_operation(Hole(spot, 4.5, thickness))
        self.paint("light_grey")


show(Flange())
