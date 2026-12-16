import pytest

from freefall.obvious import line

TABLE = [(1, {"role": "button", "title": "Apply"}), (2, {"role": "textfield", "title": "Name"}),
         (3, {"role": "button", "title": "OK"}), (4, {"role": "button", "title": "OK"})]


@pytest.mark.parametrize("text", ["click Apply", "Click the Apply button once", "please press apply."])
def test_one_exact_button_needs_no_model(text):
    assert line(text, TABLE) == "press #1"


@pytest.mark.parametrize("text", ["click OK", "click Name", "click Cancel", "click Apply and close",
                                  "click Apply twice", "type Apply", "Type Sam, then click Apply"])
def test_anything_else_goes_to_the_model(text):
    assert line(text, TABLE) is None
