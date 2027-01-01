<?php

namespace App\Enums;

enum AccountRole: string
{
    case Reader = 'reader';
    case Courier = 'courier';
    case Librarian = 'librarian';
}
